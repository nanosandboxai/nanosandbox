# Nanosandbox

Monorepo for the Nanosandbox platform — run AI coding agents in hardware-isolated microVM
sandboxes (via [libkrun](https://github.com/containers/libkrun)).

## Repository layout

| Path | Contents |
|------|----------|
| `src/` | `nanosb` CLI + TUI (clap surface in `src/main.rs`, TUI in `src/tui/`) |
| `crates/protocol` | Versioned NDJSON protocol types (source of truth for the wire) |
| `crates/client` | `SandboxClient` + live conformance tests |
| `crates/conformance` | CI-safe protocol conformance harness |
| `crates/host` | Thin host layer: supervisor client + state (no TUI, no FFI) |
| `runtime/` | MicroVM engine (libkrun FFI), OCI images; `runtime/crates/runtime-config` holds the FFI-free config types |
| `sandbox/` | Agent-aware sandbox SDK + `deploy` module + `sandbox.yml` parsing |
| `sdk/` | Eight language SDKs + conformance harness (see [`sdk/README.md`](sdk/README.md)) |
| `registries/` | Open-source MCP registry sources, agent VM images |
| `install-deps/` | Runtime dependency (libkrunfw + gvproxy) installer |
| `guest/` | In-guest exec agent (linux/aarch64, cross-compiled) |
| `docs/` | Protocol spec, ADRs, epics/plans, live-verification reports |
| `examples/` | Runnable sample sandboxes (`sandbox.yml`) across all agent types |
| `scripts/`, `test/` | Install/packaging scripts and shell-based CLI/config tests |

## Install

```bash
curl -fsSL https://github.com/nanosandboxai/nanosandbox/releases/latest/download/install.sh | bash
```

This installs the `nanosb` binary, the runtime dependencies (libkrunfw + gvproxy), and the
guest `exec-agent`, then codesigns the binary on macOS.

### Requirements

- **macOS Apple Silicon (arm64)** — stable.
- **Linux x86_64 (KVM)** — live-verified (see [`docs/live-verification-linux.md`](docs/live-verification-linux.md));
  aarch64 uses the same code path but is not yet exercised. Requires `/dev/kvm`.
- **Windows 11 x64** — native Windows Hypervisor Platform (WHP) microVMs through libkrun, run as the
  normal user; needs virtualization enabled in firmware and the Windows Hypervisor Platform feature
  (turned on once, as admin). See [`docs/windows.md`](docs/windows.md); live verification of a
  release install: [`docs/live-verification-windows.md`](docs/live-verification-windows.md).

### Windows

As your normal user (no admin):

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/nanosandboxai/nanosandbox/releases/latest/download/install.ps1 | iex"
```

This downloads `nanosb-windows-amd64.zip` from the latest release, verifies it against its `.sha256` and its `SHA256SUMS`, installs into `%USERPROFILE%\.nanosandbox\bin`, adds
it to the user `PATH`, checks the machine (`nanosb-win-setup check`) and offers to turn on the Windows
Hypervisor Platform. Requirements, workspace-mode and Docker differences, and troubleshooting:
[`docs/windows.md`](docs/windows.md).

### Build from Source

```bash
git clone https://github.com/nanosandboxai/nanosandbox.git
cd nanosandbox
cargo build --release -p nanosb-cli
```

The binary will be at `target/release/nanosb`.

`cargo check`/`cargo test` for the workspace need **no libclang and no prebuilt
libkrun**: `runtime/crates/libkrun-sys/build.rs` links the static library only when
it exists. Building libkrun itself (`runtime/scripts/build-libkrun.sh`, which the CI
`rust` job and local VM runs need) does require libclang — `libclang-dev` on Linux
with `LIBCLANG_PATH="$(llvm-config --prefix)/lib"`, or `brew install llvm` with
`LIBCLANG_PATH="$(brew --prefix llvm)/lib"` on macOS.

## Quick Start

```bash
# Check runtime prerequisites
nanosb doctor

# Pull an agent image
nanosb pull ghcr.io/nanosandboxai/nanosandbox/claude:latest

# Run a sandbox from sandbox.yml in the current directory
nanosb
```

## Usage

### TUI Mode

Running `nanosb` with no subcommand launches the interactive TUI. It auto-detects `sandbox.yml` in the current directory and starts sandboxes with a terminal multiplexer interface.

```bash
# Launch TUI with auto-detected config
nanosb

# Launch with explicit config file
nanosb --config path/to/sandbox.yml

# Launch a specific sandbox from config
nanosb --sandbox claude

# Mount a project directory into sandboxes
nanosb --project /path/to/project

# Override resources
nanosb --cpus 4 --memory 8192 --timeout 1200

# Provide runtime env pool for this TUI run
nanosb --env OPENAI_API_KEY=... --env-file .env.local

# Resume the most recent session, or a specific one
nanosb --resume
nanosb --session <session-id>
```

Notes:
- In TUI mode, startup env is runtime-only (not persisted to sessions).
- `sandbox.yml` env values take precedence over startup env for matching keys.
- Local `.env` is auto-loaded only when no `sandbox.yml` is active.
- `/add` does not import startup env automatically; select keys explicitly with `--use-env`.
- `/add --permissions <default|accept-edits|allow-all>` sets the per-agent
  permission level: `allow-all` runs the agent unattended, `accept-edits` and
  `default` require human approval of edits. `--headless` always forces `allow-all`.
- `/add` pre-accepts the agent's workspace-trust prompt (Cursor `--trust`,
  Gemini `--skip-trust`, Codex `trust_level`, Claude `hasTrustDialogAccepted`),
  since the mounted workspace is a disposable per-sandbox clone.
- On agent failure the panel keeps the agent's last output and shows the exit
  reason as a banner (no pre-flight credential popup).
- Type `/help` in the TUI for the full command list. The command surface is
  generated from a single table, so it is always in sync with what the TUI
  accepts.
- Agent, MCP, and skill configuration is **declarative**: it lives in
  `sandbox.yml` and is applied by redeploying (`nanosb apply`). There is no
  in-TUI hot-reload.
- `/add` validates that the agent has the credentials it needs before it
  creates the sandbox. Validation is **advisory** for the built-in agents that
  support browser sign-in: a missing variable is shown as a hint but the agent
  still starts and signs in through the auto-opened browser URL. Agents without
  a browser sign-in path are blocked, so they cannot start and immediately exit
  with code 1. This includes the three `oh-my-*` agents (`oh-my-openagent`,
  `oh-my-codex`, `oh-my-claude`), which have no browser sign-in and are blocked
  when their API key is missing. See
  [Prerequisite validation](https://nanosandboxai.github.io/docs/cli/tui-mode#prerequisite-validation)
  for the per-agent requirements and the browser sign-in hosts.
- When the TUI opens a browser sign-in URL that carries a `localhost` OAuth
  callback port (e.g. Codex's `redirect_uri=http://localhost:1455/auth/callback`),
  it first forwards that port to the guest's loopback via gvproxy so the
  browser redirect reaches the callback server inside the VM. Device-code flows
  remain the fallback for agents whose callback binds loopback and cannot be
  forwarded.

```bash
# Add panel and import selected startup env keys
/add claude --use-env OPENAI_API_KEY --use-env GITHUB_TOKEN

# Supported agents: claude, codex, goose, cursor, opencode, aider, gemini, crush, oh-my-openagent, oh-my-codex, oh-my-claude
# Interactive (the default): opens the agent's TUI
/add opencode
# Headless (auto-approved run): --headless (or the alias --auto-mode) with -p
/add opencode --headless -p "list files"
/add aider --headless -p "refactor the module"
# Explicit permission level: default | accept-edits | allow-all
/add claude --permissions allow-all
```

### Language SDKs

Eight protocol clients — **Rust, Python, TypeScript/Node, Go, Ruby, Java, C#/.NET, Kotlin** —
plus a language-agnostic conformance harness, all speaking protocol **v1.0.0**
(40 conformance scenarios). See [`sdk/README.md`](sdk/README.md) and the per-language
READMEs under `sdk/<lang>/`.

```bash
cargo add nanosandbox-sdk                              # Rust
pip install nanosandbox-sdk                            # Python
npm install nanosandbox-sdk                            # TypeScript/Node
go get github.com/nanosandboxai/nanosandbox/sdk/go     # Go
gem install nanosandbox-sdk                            # Ruby
dotnet add package Nanosandbox.Sdk                     # C#/.NET
```

Java and Kotlin publish to Maven Central (`ai.nanosandbox:nanosandbox-sdk` /
`nanosandbox-sdk-kotlin`) — no extra repository needed.

Every SDK **ships the runtime and auto-provisions it on first use** — there is
no separate nanosandbox install step. `ManagedRuntime` locates the
`nanosb-runtime` helper and, if it is missing, downloads and installs the
runtime into `$NANOSB_HOME`, pinned to the SDK's release version. Tune this with
the
`NANOSB_VERSION` (version to download), `NANOSB_HOME` (install root, default
`~/.nanosandbox`), and `NANOSB_OFFLINE=1` (never download) environment
variables.

```bash
# Run the conformance harness
cargo build -p nanosb-conformance
```

### containerd / CRI

The runtime exposes a shim-facing surface over the same protocol: `exec` with an
optional PTY (tty/cols/rows), a blocking `wait` returning the exit code, and
`kill` with a signal. This is the substrate for containerd/CRI integration on
Linux/KVM. See [`docs/protocol/protocol.md`](docs/protocol/protocol.md) and the
shim contract [`docs/runtime-capability-contract.md`](docs/runtime-capability-contract.md).

The supported supervisor entrypoint is `nanosb supervise`:

```bash
# Own + reap the supervisor as a child of the caller (shim entrypoint): reports
# only once the sandbox is Running and exits with the task exit code.
nanosb supervise --foreground --name my-sandbox --spec spec.json

# Detached (default): prints the child pid and returns immediately.
nanosb supervise --name my-sandbox --spec spec.json
```

A sandbox can boot a **non-OCI rootfs** directly from a host directory (no image
pull, no OCI bundle) — how a containerd snapshotter mount is handed to the VM:

```json
{ "image": "alpine", "name": "s", "rootfs": { "kind": "local_dir", "path": "/var/lib/containerd/snapshots/..." } }
```

### Testing the TUI

The TUI has a headless test suite (no terminal, no VM) plus an opt-in
end-to-end check. See [runtime/docs/TESTING.md](runtime/docs/TESTING.md) for the full guide.

```bash
# Frame, handler, and event-loop tests (no TTY, no VM) — runs in CI
cargo test -p nanosb-cli

# Scripted VM end-to-end test (requires libkrun/gvproxy + a codesigned
# binary; opt-in). Run with the real nanosb binary via NANOSB_BINARY_PATH.
NANOSB_BINARY_PATH="$PWD/target/debug/nanosb" \
  cargo test -p nanosb-cli tui::vm_test -- --ignored --nocapture

# Local pty smoke harness: drives the TUI under a real PTY
scripts/tui-smoke.sh
```

### CLI Commands

```bash
nanosb pull <image>            # Pull an image (full registry path required)
nanosb images                  # List cached images
nanosb run <image> [cmd]       # Run a command in a new sandbox (--no-monitor turns activity monitoring off)
nanosb exec <sandbox> <cmd>    # Execute a command in a running sandbox
nanosb ps [-a]                 # List sandboxes (running, or all with -a)
nanosb logs <sandbox> [-f]     # Tail a sandbox console log
nanosb attach <sandbox>        # Attach to a running sandbox
nanosb stop <sandbox>          # Stop a running sandbox
nanosb pause <sandbox>         # Pause a running sandbox (freeze the guest)
nanosb resume <sandbox>        # Resume a paused sandbox
nanosb restart <sandbox>       # Restart a sandbox (in place when running)
nanosb rm [-f] <sandbox>       # Remove a sandbox
nanosb describe <sandbox>      # Show a sandbox's resolved configuration (and `docker: <state>` when Docker is enabled)
nanosb apply [-f sandbox.yml]  # Apply sandbox.yml (redeploy); supports --dry-run/--prune/--no-monitor
nanosb doctor                  # Check runtime prerequisites
nanosb capacity                # Show host capacity, admission budget, and usage
nanosb cleanup [--dry-run]     # Clean up stale project clones
nanosb sessions [--project P]  # List saved sessions
nanosb projects                # List registered projects
nanosb projects-forget <path>  # Forget a registered project
nanosb gc [--dry-run]          # Reclaim dead supervisor state
nanosb monitor upload [sandbox] [--include-active]  # Archive activity logs to cloud storage once
nanosb monitor serve           # Keep archiving finished log segments
nanosb monitor status [--json] # What is archived and what is waiting
nanosb monitor verify-archive <sandbox>  # Check an archive for changes or missing parts
nanosb monitor metrics [sandbox]          # Prometheus/OpenMetrics text for recorded activity
nanosb monitor export-file <dir> [sandbox]# Write OCSF JSON lines (one file per run)
nanosb monitor otlp <endpoint> [sandbox]  # Push OCSF logs to an OTLP/HTTP collector (SIEM)
nanosb monitor features [sandbox]         # One feature row per run (analysis / ML training)
nanosb activity show <sandbox>            # Print recorded events (control chars escaped; --raw, --json)
nanosb activity verify <sandbox>          # Check the log's hash chain and head anchor
nanosb activity scan <sandbox>            # Report any secret-shaped value stored unredacted
nanosb activity status <sandbox>          # Which monitoring layers ran (net/fs/proc/exec/pty/console on|off)
nanosb activity detect <sandbox>          # Run detection rules and report findings (--json)
nanosb activity learn <sandbox>           # Add the run to its agent's behaviour baseline (~/.nanosandbox/monitor/profiles/)
nanosb cache prune [--all]     # Reclaim disk space from image cache
nanosb supervise [--foreground] --name <n> --spec <spec.json>  # Spawn a supervisor (host/shim entrypoint)
```

### Global Flags

| Flag | Description |
|---|---|
| `--format text\|json` | Output format (default: text) |
| `-v, --verbose` | Enable debug logging |
| `--config <path>` | Path to sandbox.yml (repeatable) |
| `--sandbox <name>` | Start only the named sandbox |
| `--project <path>` | Project directory to mount |
| `--cpus <n>` | Override CPU cores |
| `--memory <mb>` | Override memory (MB) |
| `--timeout <secs>` | Override timeout (seconds) |
| `--disk <mb>` | Override per-sandbox disk quota (MB) |
| `--max-pids <n>` | Override guest process cap |
| `--permissions <level>` | Agent permissions: default, accept-edits, allow-all |
| `-e KEY=VALUE` | Inject environment variable |
| `--env-file <path>` | Load env vars from file |
| `-r, --resume` | Resume the most recent saved session |
| `--session <id>` | Resume a specific session from history |

### Environment Variables

| Variable | Description |
|---|---|
| `NANOSANDBOX_HOME` | Base install directory (default: `~/.nanosandbox`) |
| `NANOSB_MONITOR_EXPORT` | Path of the activity export configuration (default `~/.nanosandbox/monitor/export.yml`) |
| `NANOSB_MONITOR_POLICY` | Path of the host monitor policy defaults (default `~/.nanosandbox/monitor/policy.yml`) |
| `INSTALL_DIR` | CLI binary directory (default: `$NANOSANDBOX_HOME/bin`) |
| `NANOSB_VERSION` | Version to install (default: latest) |
| `DEPS_VERSION` | Runtime-deps version to install (default: latest) |
| `NANOSB_BINARY` | Path to a local `nanosb` binary to install (skips download) |
| `NANOSB_EXEC_AGENT` | Path to a local `exec-agent` binary to install (skips download) |
| `NANOSB_HOME` | Runtime state root (default: `~/.nanosandbox`) |
| `NANOSB_LOG` | Log level for the file log |
| `NANOSB_IMAGE_MAX_AGE_SECS` | How long a sandbox start uses a cached image tag without asking the registry again (seconds; default `3600`, `0` = always ask). `nanosb pull` always asks |
| `NANOSB_REGISTRY_PATH` | Path to the registries directory (default: `~/.nanosandbox/registries`) |
| `NANOSB_GUEST_BIN_DIR` | Directory holding `exec-agent` (default: `$NANOSB_HOME/guest-bin`; on Windows the installed `bin\exec-agent` next to `nanosb.exe` is used when that is empty) |
| `NANOSB_BINARY_PATH` | Path to the `nanosb` binary used to spawn the supervisor |
| `NANOSB_MAX_VMS` | Admission budget: max concurrent sandboxes (default: `2 × CPU count`) |
| `NANOSB_MEMORY_BUDGET_MB` | Admission budget: total memory (MiB; default: 80% of host RAM) |
| `NANOSB_CPU_BUDGET` | Admission budget: total vCPU (default: `2 × CPU count`) |
| `NANOSB_DISK_BUDGET_MB` | Admission budget: minimum free disk (MiB) required to start (default: 2048) |
| `NANOSB_SANDBOX_DISK_MB` | Default per-sandbox disk cap (MiB) when `disk` is unset |
| `NANOSB_ADMISSION` | Set to `off` to disable admission control |
| `NANOSB_SESSION_IDLE_SECS` | How long a detached interactive agent session keeps running in the guest before it is killed (seconds; default `3600`, `0` = never) |
| `NANOSB_EXEC_PROTOCOL` | Set to `1` to never offer exec channel v2 to the guest agent (compatibility escape hatch; disables persistent sessions) |

### Host monitor policy

The person who launches a sandbox decides what is monitored, through its own
`monitor:` settings (`layers`, `enabled`, `max_size_bytes`). A host policy file
at `~/.nanosandbox/monitor/policy.yml` (`chmod 600`; the node agent and shim can
point `NANOSB_MONITOR_POLICY` at their own) only supplies defaults; it never
refuses a sandbox.

```yaml
layers: {proc: false}         # default layer settings, applied only to layers the sandbox does not set
max_size_bytes: 67108864      # default log size cap, used only when the sandbox sets none
redact_patterns: []           # host redaction patterns, applied everywhere (additive)
```

The old floor fields `enabled`, `pty`, `require` and `min_max_size_bytes` still
load, are ignored, and log a deprecation warning once. A policy file
that cannot be read, parsed or trusted stops the sandbox from starting rather
than being ignored.

### Archiving activity to cloud storage

To try a destination without a sandbox, write a sample log with
`cargo run -p nanosb-monitor-export --example sample_log -- <dir>`.

Workload output persisted under a sandbox's `logs/` (`console.log`,
`console.jsonl`, `stdout.log`, `stderr.log`) is redacted with the same
redactor, so `nanosb logs` shows `[REDACTED:…]` in place of known secrets.

`nanosb monitor` uploads the redacted activity log to AWS S3 (and S3-compatible
stores), Google Cloud Storage or Azure Blob Storage. The destination is set on
the host in `~/.nanosandbox/monitor/export.yml` (`chmod 600`); a `sandbox.yml`
cannot set it, because the agent may be able to edit that file.

```yaml
labels: { env: dev }                 # added to every record
object_store:
  url: az://container/prefix         # or s3://bucket/prefix, gs://bucket/prefix
  account: mystorageaccount          # az only
  # region: eu-central-1             # s3 only
  # endpoint: https://minio.example  # S3-compatible stores
  # insecure: false                  # allow plain http to a non-loopback endpoint
  poll_secs: 30                      # how often `serve` looks for new segments
include_pty: false                   # also archive terminal recordings
```

Credentials come from the environment or the cloud's workload identity, never
from this file:

| Store | Credentials |
|---|---|
| S3 | `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN`, or an instance/web identity role. `~/.aws` profiles are not read; use `eval "$(aws configure export-credentials --format env)"` |
| Google | `GOOGLE_SERVICE_ACCOUNT` (path to a key file) or application default credentials |
| Azure | `AZURE_STORAGE_ACCESS_KEY`, `AZURE_STORAGE_SAS_TOKEN`, a managed identity, or `AZURE_USE_AZURE_CLI=true` |

Every log segment is stored as the original redacted lines (`native/`), as
[OCSF](https://schema.ocsf.io) 1.10.0 JSON lines split by class and day
(`ocsf/`), and with a manifest. `verify-archive` detects changed or missing
parts; someone who can overwrite the bucket could still replace everything
consistently, so use versioning or object lock. Run
`nanosb monitor upload <sandbox> --include-active` before removing a sandbox,
otherwise its last, unfinished segment is not archived.

## Resource management & admission control

Every sandbox request (`cpus`, `memory`, `timeout`, `disk`, `max_pids`) is
checked against a host budget before it starts, so the TUI and headless modes
cannot run more sandboxes than the machine allows. Budgets are auto-derived and
overridable via the `NANOSB_*` environment variables above.

- Inspect capacity, budget, and live usage: `nanosb capacity` (or `--format json`).
- The TUI sandbox sidebar (open by default; toggle with `/sb`) shows a host
  header and per-sandbox `cpu / mem / disk` numbers, flagging `tight` or
  `OVER RAM` when requests exceed available memory.
- The same budget governs `nanosb run`, `nanosb apply`, the TUI, and the
  supervisor; concurrent spawns are serialized with short-lived reservations.
- `disk` and `max_pids` are per-sandbox and enforced by the supervisor / guest
  cgroup. `max_inodes` and `io_bps` are reserved and not enforced.
- **Disk mode** (default for images on every OS): a sandbox boots from the
  image's shared read-only ext4 disk with its own writable ext4 disk stacked
  over it (overlayfs in the guest). The writable disk's size is the `disk`
  quota (16 GiB when unset), so a write past it fails in the guest with
  `No space left on device`. The disk is sparse (it uses host space only for
  what was written), lives in the sandbox dir (stop/start keeps it,
  `fresh_rootfs` resets it) and is what snapshots copy. Changing a sandbox's
  `disk` quota recreates its writable disk. `NANOSB_OCI_ROOTFS=dir` (macOS,
  Linux) boots from an extracted directory instead.
- The host-side check (every 30 s) counts allocated bytes in the sandbox dir
  (and image bundle), not apparent file sizes, and leaves out the writable
  disk. With an extracted directory root it is what enforces `disk`. With
  Docker enabled, the sparse `docker-data.img` counts only what the in-VM
  daemon has written (images, containers, volumes), so its 20 GiB apparent
  size does not trip the quota, but Docker usage does count toward it.

Full details: <https://nanosandboxai.github.io/docs/architecture/resource-management>.

## sandbox.yml

Sandboxes are configured via `sandbox.yml`:

```yaml
defaults:
  cpus: 2
  memory: 4096
  timeout: 600
  disk: 20480             # per-sandbox disk quota in MB (0 = unlimited)
  max_pids: 512           # guest process cap (0 = default 512)
  permissions: default
  workdir: /home/developer  # guest working directory (default: the guest home)
  workspace:
    mode: isolated        # isolated (default) | shared
    fresh_rootfs: false

sandboxes:
  claude:
    image: claude
    env:
      ANTHROPIC_API_KEY: ${ANTHROPIC_API_KEY}
    env_file: .env.claude
    skills: [git-workflow, tdd]
    model: claude-sonnet-4
    permissions: accept-edits
    mcp:
      github:
        command: npx
        args: ["-y", "@modelcontextprotocol/server-github"]
    network:
      enabled: true
      mode: tsi             # tsi (default) | bridge
      scope: any            # any (default) | public | private | group | none
      ports: ["8080:80"]
      dns: ["1.1.1.1"]
    docker:
      enabled: false      # Docker starts a dockerd in the VM when enabled
      runtime: dockerd    # only dockerd is supported
      storage_driver: overlay2  # overlay2 (default) | vfs
      data_size_bytes: 21474836480  # minimum 1 GiB; sparse file, not reserved up front (warns if host free space is lower)
      network: host       # host (default) | bridge (bridge requires a libkrunfw built with the Docker netfilter overlay; the helper then advertises the docker_bridge capability, only on a protocol 1.1.0 hello)
      socket: /var/run/docker.sock  # must be under /run or /var/run
    monitor:           # activity monitoring: console, exec channel, network (Unix), processes (firmware with the eBPF sensor overlay, marker libkrunfw.activity-ebpf)
      enabled: true       # activity monitoring, master switch (default on)
      layers:             # which layers run; every layer defaults to on
        net: true
        fs: true
        proc: true        # needs firmware with the current eBPF overlay (else the start is refused); while it is on, cgroups the workload creates can limit memory and I/O only with docker.enabled, and no new cgroup v1 hierarchy can be mounted
        exec: true
        pty: true         # record redacted terminal output (default: on locally, off via node agent / shim); `monitor.pty` is a deprecated alias
        console: true
      # require: [...]    # deprecated and ignored (still accepted)
      keep: false         # on removal, move the activity log to ~/.nanosandbox/monitor/kept/<name>-<ms>/
      max_size_bytes: 268435456  # minimum 16777216 (16 MiB)
      redact:
        extra_patterns: []  # extra regexes, applied to terminal output only; overly broad ones are rejected
    mounts:
      - host: ./data
        container: /data
        readonly: true
    project:
      path: .
      branch: main
      mount_point: /home/developer
      auto_sync: false

  codex:
    image: codex
    cpus: 4
    disk: 40960             # per-sandbox override: 40 GB
    max_pids: 1024          # per-sandbox override
    run_as_root: false
    env:
      OPENAI_API_KEY: ${OPENAI_API_KEY}
    auto_mode: true
    prompt: "Refactor the module in /home/developer."

  cursor:
    type: cursor
    image: cursor
    interactive: true

  goose:
    type: goose
    image: goose

  opencode:
    type: opencode
    image: opencode
    auto_mode: true
    prompt: "Scan the project in /home/developer for TODOs."

  aider:
    type: aider
    image: aider

  gemini:
    type: gemini
    image: gemini
    env:
      GEMINI_API_KEY: ${GEMINI_API_KEY}

  crush:
    type: crush
    image: crush
    auto_mode: true
    prompt: "Add tests for the parser and run them."

  oh-my-openagent:
    type: oh-my-openagent
    image: oh-my-openagent
    env:
      OPENAI_API_KEY: ${OPENAI_API_KEY}
    auto_mode: true
    prompt: "Scan the project in /home/developer for TODOs."
    agent_config:
      .omo/omo.jsonc: |
        {
          "[native]": {
            "model_profile": "anthropic/claude-sonnet-4-5",
            "categories": { "default": { "model": "anthropic/claude-sonnet-4-5" } }
          }
        }
      .omo/agent/settings.json: |
        {
          "defaultProvider": "anthropic",
          "defaultModel": "claude-sonnet-4-5"
        }

  oh-my-codex:
    type: oh-my-codex
    image: oh-my-codex
    env:
      OPENAI_API_KEY: ${OPENAI_API_KEY}
    auto_mode: true
    prompt: "Refactor the module in /home/developer."

  oh-my-claude:
    type: oh-my-claude
    image: oh-my-claude
    env:
      ANTHROPIC_API_KEY: ${ANTHROPIC_API_KEY}
    auto_mode: true
    prompt: "Audit the codebase in /home/developer."
```

Bare agent image names (`claude`, `codex`, `goose`, `cursor`, `opencode`,
`aider`, `gemini`, `crush`, `oh-my-openagent`, `oh-my-codex`,
`oh-my-claude`) are automatically resolved to
`ghcr.io/nanosandboxai/nanosandbox/<name>:latest`; any other bare name
resolves to the matching Docker Hub library image.

The guest working directory and the project mount point default to the guest
user's **home directory** (`/home/developer`). There is no mandatory
`/workspace`: set `workdir` or `project.mount_point` explicitly when your agent
should start in a different directory.

`sandbox.yml` is validated strictly before any microVM is created. Unknown or
misspelled fields are rejected at every level (`defaults`, each sandbox, `mcp`
servers, `network`, `mounts`, `project`, `claude`, `workspace`), unknown
`skills` are rejected when an agents registry is available, and an unknown or
invalid `model` fails fast with a clear error. The model catalog is compiled
into the binary and can be overridden at `~/.nanosandbox/models.json`.

`agent_config` injects agent-native config files inline, so a sandbox can run
with a different model or provider set without editing host state dirs or
baking a custom image. Keys are guest-relative paths under the agent's state
dirs (for example `.omo/omo.jsonc` for OmO); values are the raw file body,
written verbatim into the guest. It is available on `defaults` and per-sandbox,
with per-sandbox entries overriding `defaults` per key. `agent_config` is for
non-secret settings only: secrets belong in `env:`/`secrets`, which are
encrypted and never written to disk. See
[`sandbox/README.md`](sandbox/README.md) for the full field reference.

### Interactive agent panels

By default an agent panel runs **interactively**: the agent's own interactive UI
opens in the panel, on a real TTY (keystrokes are forwarded to it). Set
`interactive: false` in `sandbox.yml` or use `--headless -p <prompt>` from the
TUI to run the agent headless, with its output captured as structured events:

```yaml
sandboxes:
  claude:
    image: localhost:5050/claude:latest
    interactive: true
```

Or per panel from the TUI:

```
/add claude --image localhost:5050/claude:latest         # interactive (default)
/add claude --headless -p "audit the codebase"           # headless
```

`--auto-mode` is accepted as a backwards-compatible alias of `--headless`.
Interactive panels are backed by the in-guest exec agent's PTY (the same channel
as `nanosb exec --tty`). Each agent runs as a **persistent guest session**. If
the panel's connection drops, or the TUI is killed and attached again, it
re-attaches to the same agent process and replays only the output it missed,
from a 1 MiB replay buffer. A detached agent keeps running for
`NANOSB_SESSION_IDLE_SECS` (default 1 hour). Sandboxes built with an older
guest agent fall back to starting a new agent. See
[`docs/protocol/exec-channel.md`](docs/protocol/exec-channel.md).

### Supported agents

Nanosandbox ships images for eleven agent CLIs in
`ghcr.io/nanosandboxai/nanosandbox/`. At boot, nanosb runs the agent's CLI
inside the VM with the invocation below (bare when interactive, with the listed
flags when headless). API keys are injected from the panel environment via
`/add --use-env <KEY>` or `nanosb --env <KEY>=...`:

| Agent | Default image | Interactive | Headless (default permissions) | API key env var(s) |
|-------|----------------|-------------|--------------------------------|--------------------|
| Claude | `.../claude:latest` | `claude` | `claude --print <prompt> --verbose --output-format stream-json --include-partial-messages` | `ANTHROPIC_API_KEY` (required) |
| Codex | `.../codex:latest` | `codex` | `codex exec --skip-git-repo-check --json <prompt>` | `OPENAI_API_KEY` (required) |
| Goose | `.../goose:latest` | `goose session` | `goose run --text <prompt>` | `OPENAI_API_KEY` or `ANTHROPIC_API_KEY` (either) |
| Cursor | `.../cursor:latest` | `cursor-agent` | `cursor-agent --message <prompt>` | none declared |
| OpenCode | `.../opencode:latest` | `opencode` | `opencode run <prompt>` | `OPENAI_API_KEY` or `ANTHROPIC_API_KEY` (either) |
| Aider | `.../aider:latest` | `aider` | `aider --message <prompt> --yes --no-auto-commits` | `OPENAI_API_KEY` or `ANTHROPIC_API_KEY` (either) |
| Gemini CLI | `.../gemini:latest` | `gemini` | `gemini -p <prompt>` | `GEMINI_API_KEY` (required) |
| Crush | `.../crush:latest` | `crush` | `crush run <prompt>` | `OPENAI_API_KEY` or `ANTHROPIC_API_KEY` (either) |
| Oh-My-OpenAgent (OmO) | `.../oh-my-openagent:latest` | `omo` | `omo -p --no-session "<prompt>"` | one of the provider keys (e.g. `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `OPENROUTER_API_KEY`, `AWS_ACCESS_KEY_ID`/`AWS_SECRET_ACCESS_KEY`, `GOOGLE_APPLICATION_CREDENTIALS`; see `registries/models/providers.yaml`) |
| Oh-My-Codex (OMX) | `.../oh-my-codex:latest` | `omx --direct` | `omx exec --skip-git-repo-check --json "<prompt>"` | `OPENAI_API_KEY` or `CODEX_API_KEY` (either) |
| Oh-My-Claude (OMC) | `.../oh-my-claude:latest` | `omc launch` | `omc ask claude "<prompt>"` | `ANTHROPIC_API_KEY` or `CLAUDE_CODE_OAUTH_TOKEN` (either) |

Image references above are shorthand for
`ghcr.io/nanosandboxai/nanosandbox/<name>:latest`. Permission flags are added
per agent rather than globally, and apply in **both** interactive and headless
modes unless noted:

- **Claude** — `--dangerously-skip-permissions` (allow-all) /
  `--permission-mode acceptEdits` (accept-edits)
- **Codex** — `--dangerously-bypass-approvals-and-sandbox` (allow-all);
  `-a on-request -s workspace-write` (accept-edits, interactive); headless
  accept-edits uses the bypass flag
- **Goose** — `GOOSE_MODE` env var (`auto` for allow-all, `smart_approve` for
  accept-edits)
- **Cursor** — `--force` (allow-all; plus `--trust --approve-mcps` in
  auto-mode); `--trust` under accept-edits auto-mode
- **OpenCode** — `--auto` (allow-all)
- **Aider** — `--yes-always` in interactive mode under allow-all and
  accept-edits (headless always passes `--yes`)
- **Gemini** — `--approval-mode yolo` (allow-all) / `--approval-mode auto_edit`
  (accept-edits)
- **Crush** — `--yolo` (allow-all)
- **OmO** — `--permission-preset full-access` (allow-all) /
  `--permission-preset accept-edits` (accept-edits)
- **OMX** — `--yolo` (interactive) /
  `--dangerously-bypass-approvals-and-sandbox` (headless), under allow-all and
  accept-edits
- **OMC** — `--madmax` (interactive and headless), under allow-all and
  accept-edits

Unlike the built-in agents, the `oh-my-*` agents have no browser sign-in and no
generated MCP or skills config (MCP/skills delivery is deferred for them).

Interactive OMX launches with `omx --direct`: the panel already owns the PTY, and
OMX's default detached tmux leader fails its authority handshake under the
sandbox (`malformed detached leader authority`).

### Reviewing and applying agent changes

Agent changes stay in the sandbox clone until you review them. From the TUI:

```
/diff [--stat]     # show what the agent changed vs the base commit
/status            # branch, dirty files, sync state
/sync [--dry-run]  # fetch agent commits to refs/nanosb/<id> in the source repo
/discard           # reset the clone to its base commit
```

The source repo is **read-only to nanosb**: no branches are created in it and
changes are never written to `refs/heads/*` — you review and apply them yourself
(`git fetch origin refs/nanosb/<id>` or the equivalent). Non-git project
directories are never modified (the repo is initialised inside the clone).

Housekeeping: `/disk` shows state usage, `/gc` reclaims dead supervisor dirs
(detected by live control-socket/PID liveness), and `nanosb gc` /
`nanosb cleanup --dry-run` reclaim disk without touching session-referenced
clones.

Other TUI commands: `/logs [n]` (console tail), `/activity [n]` (last n
recorded activity events and detector findings; the sidebar shows a `⚑N`
findings badge per sandbox), `/stop [n|name]` (stop a
sandbox, keep the panel), `/restart [n|name]` (re-boot it in place),
`/reconnect` (re-attach the panel's terminal to its running agent session,
replaying the buffered screen; if the sandbox stopped, redeploy it from its
saved config first), `/pause` and `/resume` (freeze/thaw a running
sandbox), `/exec <cmd>` (run in an exec-channel sandbox),
`/mounts`, and `/apply` (fast-forward-merge `refs/nanosb/<id>` into your
branch). Registered projects can be listed and switched with `/projects` and
`/project <n|path>` — panels from different projects coexist in one TUI.

## Advanced sandbox surface

Beyond a single container, a sandbox can expose persistent volumes, disk
snapshots, published ports, and an explicit security context. Design decisions:

- [Snapshots](docs/decisions/snapshots.md) — disk-only snapshots.
- [Volume backings](docs/decisions/volume-backings.md) — directory-backed volumes.
- [Networking & dynamic publish scope](docs/decisions/networking-dynamic-publish-scope.md).
- [Security context contract](docs/decisions/security-context-contract.md).
- [Multi-container-per-VM](docs/decisions/multi-container-per-vm.md) — v1 keeps one container per VM.
- [Docker in microVM](docs/decisions/docker-in-microvm.md) — threat model + config surface (daemon starts when enabled; use `docker run --network host` for outbound; Tier 2 bridge networking ships when the helper advertises the `docker_bridge` capability, which it does only on a protocol `1.1.0` hello (see [protocol.md §3](docs/protocol/protocol.md#3-handshake-hello--version--capability)); `SandboxSpec.registry[]` credentials also authenticate the in-VM daemon via a tmpfs `DOCKER_CONFIG`; like sandbox secrets they travel in the boot env file `<sandbox_dir>/agent/env` (0600, guest `/agent/env`), which the guest init unlinks once loaded, never in `config.json`; the workload command's env never carries them).

## Packaging

Self-contained per-language runtime bundles (helper + libkrunfw + gvproxy +
`exec-agent` + SDK sources + `LICENSE`) can be produced with
[`scripts/package-sdk.sh`](scripts/package-sdk.sh); the SDK runtime bundle the
language SDKs auto-provision (`nanosandbox-runtime-<os>-<arch>.tar.gz`, helper +
gvproxy + libkrunfw + exec-agent) is built with
[`scripts/sdk/build-runtime-bundle.sh`](scripts/sdk/build-runtime-bundle.sh); see
[`docs/runtime-setup.md`](docs/runtime-setup.md) for the runtime setup and bundle layout.

## License

Apache-2.0
