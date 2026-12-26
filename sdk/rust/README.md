# nanosandbox-sdk (Rust SDK)

The Rust SDK for the [nanosandbox](https://github.com/nanosandboxai/nanosandbox)
protocol helper. It re-exports the reference `nanosb-client` crate under the
stable `nanosandbox-sdk` name, mirroring the other language SDKs.

## Install

Requires Rust 1.94 or newer (the release toolchain) and macOS Apple Silicon or
Linux x86_64/aarch64.

```bash
cargo add nanosandbox-sdk
```

## Quickstart (complete program)

The first run downloads the per-platform runtime bundle. Save this as
`src/main.rs` in a new crate and run `cargo run`:

```rust
use nanosandbox_sdk::{ManagedRuntime, Result, SandboxBuilder, SandboxClient};

fn main() -> Result<()> {
    let rt = ManagedRuntime::start().unwrap();
    let client = SandboxClient::connect(rt.socket())?;
    let sandbox = client
        .create_with(
            SandboxBuilder::new("library/alpine:latest")
                .name("demo")
                .cpus(1)
                .memory_mb(512),
        )?;

    sandbox.start()?;
    let out = sandbox.exec("echo", &["hello from a microVM"])?;
    print!("{}", out.stdout);

    sandbox.remove(true)?;
    drop(rt);
    Ok(())
}
```

`remove(true)` stops the sandbox first. `remove(false)` of a sandbox that runs is refused
(`invalid_state`): wait until it has stopped, or try again.

Expected output:

```text
hello from a microVM
```

## Examples

Two runnable programs live in `examples/`, run from the repository root:

- `quickstart` creates a sandbox, runs `sh -c 'echo hello from rust SDK; uname -sm'`,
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

The Rust `docker` example sets the typed `SandboxSpec::docker`
(`nanosandbox_sdk::protocol::DockerConfig`); `protocol:` comes from a
handshake through `nanosandbox_sdk::connection::Connection`, since
`SandboxClient` does not expose the negotiated version.

macOS / Linux:

```bash
cargo run -p nanosandbox-sdk --example quickstart                         # managed helper
cargo run -p nanosandbox-sdk --example quickstart -- /path/to/helper.sock
cargo run -p nanosandbox-sdk --example docker -- /path/to/helper.sock
```

Windows (PowerShell; the endpoint is still a path, mapped to a named pipe):

```powershell
cargo run -p nanosandbox-sdk --example quickstart                            # managed helper
cargo run -p nanosandbox-sdk --example quickstart -- C:\path\to\helper.sock
cargo run -p nanosandbox-sdk --example docker -- C:\path\to\helper.sock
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
created example-rust-12345 (running)
exec exit=0
  | hello from rust SDK
  | Linux x86_64
fs read: written by the rust SDK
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
created example-docker-rust-12345 (running)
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

The snippet below is a fragment; see the Quickstart for a complete program.

```rust
use nanosandbox_sdk::{SandboxBuilder, SandboxClient};

let client = SandboxClient::local()?;
let sandbox = client
    .create_with(SandboxBuilder::new("alpine:latest").name("demo"))?;
let out = sandbox.exec("echo", &["hi"])?;
assert_eq!(out.stdout, "hi\n");
```

**Output size:** `exec` buffers the command's output in the helper: at most 64 MB of stdout and stderr together, past which the call fails. `exec_stream` streams it and has no limit.

## Managing a real sandbox (`ManagedRuntime`)

`ManagedRuntime::start()` locates and starts the real `nanosb-runtime` helper on
a private socket so you can boot and manage microVMs without launching it
yourself. Dropping the value kills the helper and removes its temp directory:

```rust
use nanosandbox_sdk::{ManagedRuntime, SandboxBuilder, SandboxClient};

let rt = ManagedRuntime::start()?;
let client = SandboxClient::connect(rt.socket())?;
let sandbox = client
    .create_with(SandboxBuilder::new("library/alpine:latest").name("demo"))?;
let out = sandbox.exec("echo", &["hello from a microVM"])?;
drop(rt);
```

The helper is found via `NANOSB_RUNTIME_BIN` → `$NANOSB_HOME/bin/nanosb-runtime`
→ `PATH` → the repo `target/debug/nanosb-runtime`.

If the helper is **not** found, `ManagedRuntime` auto-provisions it: it runs the
shared `ensure-runtime.sh` provisioner (located via `NANOSB_PROVISIONER` → the
repo `scripts/sdk/ensure-runtime.sh`, or an embedded copy shipped with this
crate), which downloads, verifies, and installs the per-platform runtime bundle
under `$NANOSB_HOME`, pinned to the SDK's release version. Config comes from the
environment: `NANOSB_HOME`, `NANOSB_VERSION` (required to download),
`NANOSB_RUNTIME_URL`, `NANOSB_RUNTIME_SHA256`, `NANOSB_OFFLINE=1` to never
download, and `NANOSB_PROVISIONER`.

The bundle is checked against the sha256 published beside it
(`<bundle>.sha256`), or against `NANOSB_RUNTIME_SHA256` when that is set.
A mismatch installs nothing, and neither does a mirror (`NANOSB_RUNTIME_URL`)
without that file: set `NANOSB_RUNTIME_SHA256` for it.

## Building

```bash
cargo build -p nanosandbox-sdk
```

## Headless code agents

Run Claude, Codex, or another coding agent in the sandbox instead of Alpine:
see [Headless Code Agents](https://nanosandbox.ai/docs/sdk/agents) and the
shared example in [`../README.md`](../README.md).

## Testing

The SDK is covered by the `nanosb-client` unit suite (in-process fake helper,
no VM required) plus unit tests for the `ManagedRuntime` resolution logic:

```bash
cargo test -p nanosb-client
cargo test -p nanosandbox-sdk
```