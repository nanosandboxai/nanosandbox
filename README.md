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
| `crates/commands` | Shared slash-command parser, help table, completion (no TUI, no FFI) |
| `crates/host` | Thin host layer: supervisor client + state, shared agent create path (no TUI, no FFI) |
| `crates/mcp-broker` | The desktop app's MCP sign-in: OAuth on the host and the local proxy sandboxes reach signed-in MCP servers through (no TUI, no FFI, no Tauri; see [`docs/desktop.md`](docs/desktop.md#signing-in-to-mcp-servers)) |
| `runtime/` | MicroVM engine (libkrun FFI), OCI images; `runtime/crates/runtime-config` holds the FFI-free config types |
| `sandbox/` | Agent-aware sandbox SDK + `deploy` module + `sandbox.yml` parsing |
| `sdk/` | Eight language SDKs + conformance harness (see [`sdk/README.md`](sdk/README.md)) |
| `registries/` | Open-source MCP registry sources, agent VM images |
| `install-deps/` | Runtime dependency (libkrunfw + gvproxy) installer |
| `guest/` | In-guest exec agent (linux/aarch64, cross-compiled) |
| `desktop/` | Nanosandbox Desktop app (Tauri 2 + Lit; see [`docs/desktop.md`](docs/desktop.md)): runtime manager with the bundled runtime, Workspace (agent panes as tabs, the default, or a grid) with the TUI's slash commands and `/kill` project teardown, Sandboxes view with a detail drawer (logs, files with upload, snapshots, secrets), Images and Volumes views, New sandbox sheet (`/add` as a form, ⌘N), ⌘K command palette, the Skills and MCP servers stores (an OAuth MCP server signs in once in the app, and sandboxes reach it through the app's proxy), and Settings (Sandboxes: the new-sandbox defaults, provider keys in its own encrypted secret store, runtime & storage, terminal & appearance). `desktop/src-tauri` is the `nanosb-desktop` crate (protocol client only, no FFI) |
| `ui/` | `@nanosandbox/ui`: the shared UI kit (design tokens and `nsb-*` Lit components) used by the desktop app; see [`ui/README.md`](ui/README.md) |
| `docs/` | Protocol spec, ADRs, epics/plans, live-verification reports |
| `examples/` | Runnable sample sandboxes (`sandbox.yml`) across all agent types |
| `scripts/`, `test/` | Install/packaging scripts and shell-based CLI/config tests |

## Install

```bash
curl -fsSL https://github.com/nanosandboxai/nanosandbox/releases/latest/download/install.sh | bash
```

This installs the `nanosb` binary, the runtime dependencies (libkrunfw + gvproxy), and the
guest `exec-agent`, then codesigns the binary on macOS. For the desktop app, see
[Install the desktop app](#install-the-desktop-app).

### Install the desktop app

```bash
curl -fsSL https://github.com/nanosandboxai/nanosandbox/releases/latest/download/install-desktop.sh | bash
```

The script downloads the app for your platform from the release, checks its
sha256 against `checksums-desktop.sha256` and installs it without `sudo`:

- **macOS Apple Silicon:** `Nanosandbox.app` into `/Applications` (or
  `~/Applications` when `/Applications` is not writable by you). The app is
  ad-hoc signed (no Apple Developer ID yet); a download with `curl` carries no
  quarantine flag, so it opens with no Gatekeeper prompt. Open it with
  `open -a Nanosandbox`. Quit the app before you re-run the script to update.
- **Linux x86_64:** the AppImage into
  `~/.local/share/nanosandbox-desktop/Nanosandbox.AppImage`, the command
  `~/.local/bin/nanosandbox-desktop` and a menu entry. AppImages need FUSE 2
  (`sudo apt install libfuse2`, `libfuse2t64` on Ubuntu 24.04 and later).
  `NANOSB_DESKTOP_FORMAT=deb` installs the `.deb` with
  `sudo apt-get install` instead (it says so first). `/dev/kvm` must be
  readable and writable (`sudo usermod -aG kvm $USER`, then log out and in).

`NANOSB_VERSION=0.4.0` installs a given release. The app installs its runtime
into `~/.nanosandbox/desktop/` on first launch; the script itself writes
nothing under `~/.nanosandbox`.

- **Windows 11 x64:** use `install-desktop.ps1` in PowerShell, as your
  normal user (no admin):

  ```powershell
  powershell -ExecutionPolicy Bypass -c "irm https://github.com/nanosandboxai/nanosandbox/releases/latest/download/install-desktop.ps1 | iex"
  ```

  (If that URL answers 404, use the versioned one:
  `.../releases/download/v0.4.0/install-desktop.ps1`.)
  It checks `nanosandbox-desktop-windows-amd64-setup.exe` against
  `checksums-desktop.sha256` and runs it silently (a per-user installer into
  `%LOCALAPPDATA%\Nanosandbox`). The installer is not signed yet, but a file
  downloaded this way gets no SmartScreen prompt; a `-setup.exe` downloaded
  in a browser does (*More info → Run anyway*, after checking its checksum).
  Windows Hypervisor Platform must be on, as for the CLI; the script tells
  you when it is off and offers to turn it on. The app installs its runtime
  into `%USERPROFILE%\.nanosandbox\desktop\runtime\<version>\bin` on first
  launch. Uninstall with `uninstall-desktop.ps1` the same way (`-RemoveData`
  also removes the app's own data).

Or download the installer from the
[latest release](https://github.com/nanosandboxai/nanosandbox/releases/latest):
`nanosandbox-desktop-darwin-arm64.dmg` (drag **Nanosandbox** to Applications;
a `.dmg` downloaded in a browser is quarantined, so the first launch is
blocked: open *System Settings → Privacy & Security* and click **Open
Anyway**), `nanosandbox-desktop-linux-amd64.AppImage` or
`nanosandbox-desktop-linux-amd64.deb`.

Uninstall (keeps sandboxes, images and the CLI; `PURGE_DESKTOP_DATA=1` also
removes the app's own data in `~/.nanosandbox/desktop`):

```bash
curl -fsSL https://github.com/nanosandboxai/nanosandbox/releases/latest/download/uninstall-desktop.sh | bash
```

### Requirements

- **macOS Apple Silicon (arm64)** — stable.
- **Linux x86_64 (KVM)** — live-verified (see [`docs/live-verification-linux.md`](docs/live-verification-linux.md));
  aarch64 uses the same code path but is not yet exercised. Requires `/dev/kvm`
  and Linux 4.16 or later on the host.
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
it exists. Building libkrun itself (`runtime/scripts/build-libkrun.sh`, which CI's
runtime and TUI checks and local VM runs need) does require libclang — `libclang-dev` on Linux
with `LIBCLANG_PATH="$(llvm-config --prefix)/lib"`, or `brew install llvm` with
`LIBCLANG_PATH="$(brew --prefix llvm)/lib"` on macOS.

### CLI and desktop app side by side

The install script (CLI + TUI) and the desktop app are separate
installations: each can be installed, updated and removed without touching
the other. The script owns `~/.nanosandbox/{bin,libs,guest-bin}`; the desktop
app keeps its runtime in `~/.nanosandbox/desktop/runtime/<version>/` and its
own helper socket. Both use the same sandboxes, images and volumes. Sharing
them needs both runtimes at 0.4.0 or later (the image cache locks);
`nanosb doctor` warns when one is older. `nanosb doctor`, the TUI (before it
opens; a failed check stops it) and the desktop app's startup screen run the
same checks (`nanosb_host::doctor`: platform and
virtualization — Hypervisor.framework, or `/dev/kvm` readable and writable —
the VM firmware, `gvproxy`, the guest exec agent and the hypervisor
entitlement); `nanosb doctor` and the TUI also warn when the runtime can open
too few files at once (`open_files`: under 65,536 on Linux, 10,240 on macOS).
`--format json` lists each one under `checks` (`id`, `name`,
`status`, `message`, `fix`, `command`) next to the earlier `errors` and
`warnings`. Uninstalling the CLI with its data
purge keeps the desktop app's files in `~/.nanosandbox/desktop`.

## Quick Start

```bash
# Check runtime prerequisites (also lists the installed CLI and desktop app)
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
- A saved session holds the names of the variables its sandboxes had, never their
  values (nor an MCP server's `env`, `headers` and `url` values, or registry logins).
  `--resume` / `--session` look them up again: in `sandbox.yml`, then the startup env
  (`.env`, `--env-file`, `--env`). The host's environment is asked only for the agent's
  API keys and for names whose value came from there before (a session saved by
  0.4.0-rc5 or older does not say: for any name). The TUI says which names are not set,
  and which have a value from another place than before.
- Sessions are files in `$NANOSB_HOME/sessions/<project hash>/` (default
  `~/.nanosandbox/sessions`), which only the user can read. Those that 0.4.0-rc5 or
  older saved can hold values: they are removed when that session is resumed and saved
  again (`/quit`). Delete the files of sessions you no longer resume (`/destroy`
  deletes all of the project), and change a key that others could have read there.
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
- While a new panel boots, its loading line names the current boot phase and
  its detail, e.g. `Booting microVM: Checking resources`, then `Image (cached)`
  or `Image (pulling <ref> 45/120 MB)`, `Root filesystem`, `Network`,
  `Starting microVM`, `Guest boot` (the supervisor's `state.json` `boot` phase,
  see [`docs/runtime-capability-contract.md`](docs/runtime-capability-contract.md)).
- Type `/help` in the TUI for the full command list. The command surface is
  generated from a single table, so it is always in sync with what the TUI
  accepts.
- Agent, MCP, and skill configuration is **declarative**: it lives in
  `sandbox.yml` and is applied by redeploying (`nanosb apply`). There is no
  in-TUI hot-reload.
- `/add` validates that the agent has the credentials it needs before it
  creates the sandbox. Validation is **advisory** for the built-in agents that
  can sign in or set up keys inside the agent: a missing variable is shown as
  a hint but the agent still starts and signs in through the auto-opened
  browser URL — or, for `oh-my-openagent` (OpenCode-based), takes a provider
  key in its own UI. Agents without such a path are blocked, so they cannot
  start and immediately exit with code 1. This includes `oh-my-codex` and
  `oh-my-claude`, which are blocked when their API key is missing, and
  `gemini`: Google ended Gemini CLI sign-in for personal Google accounts on
  2026-06-18, so Gemini needs `GEMINI_API_KEY` (Gemini API), or
  `GOOGLE_API_KEY` with `GOOGLE_CLOUD_PROJECT` or
  `GOOGLE_GENAI_USE_VERTEXAI=true` (Vertex AI). Then the sandbox's
  `~/.gemini/settings.json` gets `security.auth.selectedType` (`vertex-ai`
  for that Vertex setup, else `gemini-api-key`), so Gemini CLI skips its
  auth menu; a type it already sets is kept unless it is one of these two
  (updated when the keys change). A `GOOGLE_API_KEY` alone selects nothing
  (it may be an AI Studio key, which Vertex refuses). A headless start always
  needs a key. See
  [Prerequisite validation](https://nanosandboxai.github.io/docs/cli/tui-mode#prerequisite-validation)
  for the per-agent requirements and the browser sign-in hosts.
- When the TUI opens a browser sign-in URL that carries a `localhost` OAuth
  callback port (e.g. Codex's `redirect_uri=http://localhost:1455/auth/callback`),
  it first forwards that port to the guest's loopback via gvproxy so the
  browser redirect reaches the callback server inside the VM. Device-code flows
  remain the fallback for agents whose callback binds loopback and cannot be
  forwarded. Only `http` and `https` addresses are opened, on macOS, Linux and
  Windows alike, at most five for a panel in ten minutes (then the address is shown,
  and `/reconnect` allows more); if the browser can't be
  opened, or there is no desktop (over SSH), the TUI shows the address.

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

### Desktop app

**Nanosandbox Desktop** (`desktop/`, Tauri 2 + Lit + xterm.js) is a native app
for the same sandboxes: a Workspace (agent panes as tabs like the TUI, or a
grid) with the TUI's slash commands,
a Sandboxes table with a detail drawer (logs, files, snapshots, secrets),
Images, Volumes, a New sandbox sheet (⌘N), a ⌘K command palette and Settings
(Sandboxes: the new-sandbox defaults, provider keys saved in its own encrypted secret store, disk usage and
cleanup, terminal and theme). It is a
protocol client only (no FFI) with its own `nanosb-runtime` helper and
runtime files (separate from the CLI's; sandboxes, images and volumes are
shared with the TUI); closing it never stops sandboxes, and reopening
reattaches their panes.

- **Install:** `install-desktop.sh` or the `.dmg` / `.AppImage` / `.deb`
  from the release (Windows: `install-desktop.ps1` or the `-setup.exe`); see
  [Install the desktop app](#install-the-desktop-app).
  The runtime (`nanosb-runtime`, gvproxy, libkrunfw, exec-agent) is bundled
  and installed by the app into its own folder, separate from the CLI's.
- **Platforms:** macOS arm64, Linux x86_64 and Windows 11 x64. On Windows the
  release builds `nanosandbox-desktop-windows-amd64-setup.exe` (per-user NSIS
  installer, unsigned: SmartScreen asks once); the installer, the bundled
  runtime's install and update, microVM sandboxes end to end through the
  desktop core and the installed app's GUI were verified on a Windows 11 x64
  test machine (2026-12-18, before the runtime moved into its version folder;
  see [`docs/desktop.md`](docs/desktop.md#platforms)). In-app updates cover
  macOS and the AppImage; on Windows, install a new version over the old one.
- **Build / run from source:**

```bash
npm --prefix desktop ci
npm --prefix desktop run tauri dev     # run the app (dev)
cargo test -p nanosb-desktop           # Rust core tests
npm --prefix desktop test              # Vitest
npm --prefix desktop run test:e2e      # Playwright (test-only IPC stub)
```

Packaging, signing, the data files (`$NANOSB_HOME/desktop/workspace.json`,
`recent.json`), the keymap, measured performance budgets and known limitations
are in [`docs/desktop.md`](docs/desktop.md).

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

# Detached (default): prints the child pid and returns once the supervisor has
# written its first state, within moments; exits 1 when it ends before that.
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
nanosb run <image> [cmd]       # Run a command in a new sandbox and end with its exit code (127: not found; it says why); --no-monitor turns activity monitoring off
nanosb exec <sandbox> <cmd>    # Execute a command in a running sandbox (its output is streamed, any size)
nanosb ps [-a]                 # List sandboxes (running, or all with -a)
nanosb logs <sandbox> [-f]     # Tail a sandbox console log
nanosb attach <sandbox>        # Attach to a running sandbox
nanosb stop <sandbox>          # Stop a running sandbox (asks first when files end with its run; --yes: not)
nanosb pause <sandbox>         # Pause a running sandbox (freeze the guest)
nanosb resume <sandbox>        # Resume a paused sandbox
nanosb restart <sandbox>       # Restart a sandbox (in place when running;
                               # refused, with what to do, when nanosb was
                               # replaced on Linux since it was started; what
                               # a stop would delete is named first);
                               #   a stopped one needs its environment again: -e KEY[=VALUE],
                               #   --env-file, or --allow-no-env to start without
                               #   --new-disk replaces a damaged disk, keeping its state
                               #   (--discard-unsaved: also one with the project on it, Windows);
                               #   --from <folder>: once, where an earlier version saved relative paths
nanosb rm [-f] [--discard-unsaved] <sandbox>  # Remove a sandbox (--discard-unsaved: also one that works on its own disk, saved or not, Windows)
nanosb describe <sandbox>      # Show a sandbox's resolved configuration (and `docker: <state>` when Docker is enabled)
nanosb apply [-f sandbox.yml]  # Apply sandbox.yml (redeploy); supports --dry-run/--prune/--yes/--no-monitor
nanosb doctor                  # Check runtime prerequisites
nanosb capacity                # Show host capacity, admission budget, and usage
nanosb cleanup [--dry-run]     # Clean up stale project clones (--clone <path>: only that one;
                               #   with --no-limits however large it is)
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
nanosb cache prune [--all]     # Reclaim disk space from image cache (never a running sandbox's files)
nanosb supervise [--foreground] --name <n> --spec <spec.json>  # Spawn a supervisor (host/shim entrypoint)
```

A `<sandbox>` is a single name, never a path: every command refuses an empty or
blank one, `.` and `..`, `/`, `\`, a drive (`C:`) and control characters (on
Windows also `:` and a dot or space at the end), and changes nothing (so `nanosb rm "$NAME"` with an unset `NAME` is an error).
A sandbox that an earlier version gave such a name is still listed, and
`nanosb stop` and `nanosb rm` take exactly that name. A
sandbox declared in `sandbox.yml` has a stricter rule: `a-z`, `0-9` and `-`, at
most 64.

**A stopped sandbox starts with the environment it had, or not at all.** The
values are in none of its files, only their names and where they came from. A
start looks them up there again: `nanosb run -e KEY` in the environment,
`--env-file` in the file, `nanosb apply` in the `sandbox.yml` (with its
`env_file` and `${VAR}`s). What was typed as `-e KEY=VALUE`, or given by the TUI,
the desktop app or an SDK, is taken from a variable of the same name only if the
whole environment is then the one of the last run (by its keyed digest).
The helper, which starts sandboxes for the SDKs and the desktop app, uses any
variable of its own only under that condition: it may have been started in another
shell. Otherwise `nanosb restart` names what is missing and starts nothing: give it with
`-e KEY=VALUE`, `-e KEY` or `--env-file`, or start without it with
`--allow-no-env`. The desktop app looks in its own stores first. A sandbox that an
earlier version made may have no names on record. It starts, and a notice says that
nobody knows whether it had variables, until you give them, or say that there are
none with `--allow-no-env`. A restart in place keeps the
environment.

`nanosb apply` compares each entry with the config hash its running/stopped
sandbox recorded: *created* (no state), *recreated* (config changed, or
`--force`), *started* (stopped, unchanged) or *unchanged* (running, unchanged).
A relative path in the file (`project.path`, `mounts`, `env_file`) starts at the
folder of the file, wherever you run the command and however you name the file.
What is saved and compared is the whole path. Earlier versions saved
such paths as they were; that still counts as the same config. A stopped sandbox
with such a record is not started by a restart, in the CLI, the TUI or the
desktop app, as nobody knows the folder. Say which one it is, the folder
`nanosb apply` was run in: `nanosb restart --from <folder> <sandbox>` saves the
whole paths, prints them, and starts it as it is (so does the next `nanosb apply` of
its file). If the `sandbox.yml` is not in that folder it asks first (without a
terminal it needs `--yes`), and another `--from` corrects a wrong one.
**Behaviour change:** the config hash no longer includes the env values (they
travel in the boot env, never in the config) or the desktop app's `nanosb.*`
labels, so a running sandbox whose entry sets `env:` / `env_file` is now
*unchanged* instead of always being stopped and recreated. Env changes are
still detected: the recorded hash is the config hash plus an HMAC-SHA256 of
the sorted env map keyed by a per-sandbox random salt
(`<sandbox dir>/env.salt`, 32 bytes, mode 0600, created when the sandbox is
created), so `state.json` never holds env values, and an entry whose env
changed is *recreated*. A sandbox created before this has no salt yet: its env
counts as unknown (never a spurious recreate) until its next recreate or start
creates the salt.
Upgrading does **not** recreate existing sandboxes: apply also accepts the
hash a pre-upgrade supervisor recorded (the raw config, same bytes), and a
supervisor started by this version records the new hash. The one exception:
a sandbox the desktop app created before this change recorded its `nanosb.*`
labels in that legacy hash, so a CLI apply of the same file sees a different
config and recreates it once.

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
| `NANOSB_HOME` | Base install directory (default: `~/.nanosandbox`); the same variable every `nanosb` component reads. `NANOSANDBOX_HOME` is still accepted as an alias |
| `NANOSB_MONITOR_EXPORT` | Path of the activity export configuration (default `~/.nanosandbox/monitor/export.yml`) |
| `NANOSB_MONITOR_POLICY` | Path of the host monitor policy defaults (default `~/.nanosandbox/monitor/policy.yml`) |
| `INSTALL_DIR` | CLI binary directory (default: `$NANOSB_HOME/bin`) |
| `NANOSB_VERSION` | Version to install (default: latest). Releases up to v0.4.0-rc5 publish no checksum for the CLI: `install.sh` refuses them; use the `install.sh` of that release, or `NANOSB_CHECKSUMS` |
| `DEPS_VERSION` | Runtime-deps version to install (default: latest). With a release up to v0.4.0-rc5, that release's own `install-deps.sh` downloads its bundle again and does not check it |
| `NANOSB_BINARY` | Path to a local `nanosb` binary to install (skips download) |
| `NANOSB_CHECKSUMS` | `install.sh`, `install-deps.sh` and `uninstall.sh`: a local file with `<sha256>  <name>` lines, used instead of the release's `checksums.sha256`. Everything is downloaded and checked before anything is installed; a mismatch or a missing checksum ends the installation with exit code 3 |
| `NANOSB_EXEC_AGENT` | Path to a local `exec-agent` binary to install (skips download) |
| `NANOSB_HOME` | Runtime state root (default: `~/.nanosandbox`; an empty value counts as unset) |
| `NANOSB_RUNTIME_DIR` | A folder holding one complete runtime (`bin/gvproxy`, `libs/`, `guest-bin/`): when set, the runtime uses only those files. The desktop app sets it for its own runtime; leave it unset for the CLI |
| `NANOSB_LOG` | Log level for the file log |
| `NANOSB_IMAGE_MAX_AGE_SECS` | How long a sandbox start uses a cached image tag without asking the registry again (seconds; default `3600`, `0` = always ask). `nanosb pull` always asks. For a sandbox whose spec has `pull_policy` `missing` or `never` it has no effect |
| `NANOSB_REGISTRY_PATH` | Path to the registries directory (default: `~/.nanosandbox/registries`) |
| `NANOSB_SKILLS_LOCAL_CATALOG_URL` | URL of the built-in Nanosandbox skills catalog list, used by the CLI and TUI (the desktop app does not offer this catalog) (default: `skills-local.json` in `nanosandboxai/nanosandbox-ai`; empty: none) |
| `NANOSB_SKILLS_PUBLIC_CATALOG_URL` | URL of the built-in public skills catalog list (default: `https://openskills.space/api/skills`; empty: none) |
| `NANOSB_LOCAL_SKILLS_RAW_BASE_URL` | Base URL the Nanosandbox catalog's skill `path`s are read from (default: this repo's `registries/` on `raw.githubusercontent.com`). Must be `https://` (`http://` only for `localhost` / `127.0.0.1`); skill files under any other URL are refused |
| `NANOSB_SKILLS_HTTP_TIMEOUT_SECS` | Timeout for each skills catalog / skill file request (seconds; default: 10) |
| `NANOSB_GUEST_BIN_DIR` | Directory holding `exec-agent` (default: `$NANOSB_HOME/guest-bin`; on Windows the installed `bin\exec-agent` next to `nanosb.exe` is used when that is empty) |
| `NANOSB_BINARY_PATH` | Path to the `nanosb` binary used to spawn the supervisor |
| `DOCKER_CONFIG` | Folder of Docker's `config.json`, whose sign-ins (`docker login`, credential helpers) image pulls use (default: `~/.docker`). A credential helper that does not answer within 30 s is left out: the pull goes on without a sign-in and says so |
| `NANOSB_MAX_VMS` | Admission budget: max concurrent sandboxes (default: `2 × CPU count`) |
| `NANOSB_MEMORY_BUDGET_MB` | Admission budget: total memory (MiB; default: 80% of host RAM) |
| `NANOSB_CPU_BUDGET` | Admission budget: total vCPU (default: `2 × CPU count`) |
| `NANOSB_DISK_BUDGET_MB` | Admission budget: minimum free disk (MiB) required to start (default: 2048) |
| `NANOSB_SANDBOX_DISK_MB` | Default disk cap (MiB) of a new sandbox without `disk`. One that is there keeps the size it was made with, whoever starts it |
| `NANOSB_ADMISSION` | Set to `off` to disable admission control |
| `NANOSB_HELPER_LOG` | File the `nanosb-runtime` helper appends its log to (made for your user alone; it grows without a limit, so set it to look for a fault, not for good; default: its standard error, which most SDKs discard) |
| `NANOSB_GUEST_WAIT_SECS` | How long a start waits for the guest agent to answer before it fails (seconds; default: 90) |
| `NANOSB_SESSION_IDLE_SECS` | How long a detached interactive agent session keeps running in the guest before it is killed (seconds; default `3600`, `0` = never) |
| `NANOSB_EXEC_PROTOCOL` | Set to `1` to never offer exec channel v2 to the guest agent (compatibility escape hatch; disables persistent sessions, and a command that takes no input any more can't be ended) |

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
  cgroup. `max_inodes` and `io_bps` are
  accepted and have no effect.
- **Disk mode** (default for images on every OS): a sandbox boots from the
  image's shared read-only ext4 disk with its own writable ext4 disk stacked
  over it (overlayfs in the guest). The writable disk's size is the `disk`
  quota (16 GiB when unset), so a write past it fails in the guest with
  `No space left on device`. The disk is sparse (it uses host space only for
  what was written), lives in the sandbox dir (stop/start keeps it)
  and is what snapshots copy. No start makes it anew for another size: with a larger
  `disk` it grows at the next start, with its files; it never gets smaller, and a start with a
  smaller `disk` says so (`nanosb restart --new-disk <sandbox>` then gives it a new one, and
  the old one stays as `rw-other-size.ext4`). Nothing that the guest writes raises that size: a
  disk that says it is larger than it was made is refused, and `--new-disk` keeps that one too. With `fresh_rootfs: true` each start has a new
  disk; one from before that was set stays, once, as `rw-before-fresh.ext4` (on Windows
  it is refused for a sandbox that works on its own disk: `workspace.mode: isolated`). It has an ext4 journal (up to
  64 MiB of the disk), so a sandbox that is killed, or whose VM process
  crashes, starts again with a sound disk; what the guest wrote in the last
  seconds and had not synced may be missing, as after a power cut. A VM never
  outlives its supervisor: if that is killed, the VM ends within a second, in
  the same way. `stop`, `restart` and a snapshot have the guest agent write
  the disks first (15 s at most; a stop also holds them, so what a program
  was told is written is kept), `kill` tries to for a second; when that is
  not enough, the sandbox's notices say so. The image needs no `sync`
  program for it. If the guest finds its disk damaged
  the start fails and says so; `nanosb restart --new-disk <sandbox>` (or
  Recreate in the desktop app) gives it a new one: installed packages and
  other files on the disk are lost, its `state/` (conversations, sign-ins)
  and its project stay. Otherwise it replaces only a disk over a `disk_image` root that is another
  image now, or one that is larger than its `disk`. The old one is kept
  as `rw-damaged.ext4` in the sandbox's folder until the sandbox runs on the
  new one; if it does not start, the old one is put back. One that is sound, and only
  over another image, stays there for good, as `rw-other-image.ext4`. If that is cut short
  the same command goes on with the kept disk. A snapshot or fork of a running sandbox clones
  the disk in one step on APFS; elsewhere its VM is suspended while the disk
  is copied. `NANOSB_OCI_ROOTFS=dir` (macOS,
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
    mode: shared          # isolated | shared: where the TUI's panels and, on
                          # Windows, `nanosb apply` work; see "nanosb apply works
                          # in the folder itself" below. Leave it out for the default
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
      github:                 # local (type: stdio, the default): runs in the VM
        command: npx
        args: ["-y", "@modelcontextprotocol/server-github"]
        env:
          GITHUB_TOKEN: ${GITHUB_TOKEN}
      linear:                 # remote: type http (Streamable HTTP) or sse
        type: http
        url: https://mcp.linear.app/mcp
        headers:
          Authorization: "Bearer ${LINEAR_API_KEY}"
        enabled: true         # false leaves the server out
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
    project:              # nanosb apply mounts this folder directly (no clone)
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

MCP servers are local (`type: stdio`, the default: `command`, optional `args`
and `env`) or remote (`type: http` or `sse`: `url`, optional `headers`); mixing
the two sets of fields is rejected. Codex, Goose and OpenCode have no SSE
transport and skip `sse` servers with a warning; Aider and the `oh-my-*` agents
get no MCP config. `${VAR}` in MCP `env`, `headers` and `url` is filled in from
the host environment when set and left as written otherwise. See
[sandbox/README.md](sandbox/README.md#per-agent-config-formats) for each agent's
format.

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

Unlike the built-in agents, `oh-my-codex` and `oh-my-claude` have no sign-in of
their own in the sandbox (`oh-my-openagent` takes a provider key inside its UI),
and none of the `oh-my-*` agents gets generated MCP or skills config (MCP/skills
delivery is deferred for them).

Interactive Goose with no provider (no `GOOSE_PROVIDER` in the environment and
none saved in the sandbox's `~/.config/goose/config.yaml`) runs `goose configure`
first, then `goose session`, instead of exiting with "No provider configured".
Headless Goose never runs `goose configure`.

Interactive Codex (0.171+) starts a background app server that it checks with
`ps`. The base image installs `procps` for it (this ships with the next image
release: agent images are rebuilt on release tags); until then, and on any image
without `ps`, the sandbox starts interactive Codex with `--no-daemon` (the launch
wrapper adds it only when `ps` is missing). Headless `codex exec` is unchanged.

Interactive OMX launches with `omx --direct`: the panel already owns the PTY, and
OMX's default detached tmux leader fails its authority handshake under the
sandbox (`malformed detached leader authority`).

### Reviewing and applying agent changes

A sandbox created with a git project (`/add --project`, the desktop's *Git
repo*) works in an isolated clone of it: the clone, on its own `nanosb/<id>`
branch, is what is mounted at `/home/developer`, so your folder changes only
through `/sync` / `/apply` (or your own `git fetch`). A folder that is not a git
repository is mounted directly (the agent works in the folder; nothing is
copied). For a folder holding several repositories, each is cloned and the
top-level files are copied in: changes to files outside the repositories
(top-level files) are not carried back. A symlink, a file over 50 MB, one that
is not a regular file, or one past 200 MB of top-level files in all is left out,
and the TUI and the desktop name each one with the reason. Restarting a stopped sandbox whose
clone was removed is refused: recreate it. Sandboxes created before this was
fixed mounted the source folder itself; recreate them to get a clone.

**`nanosb apply` works in the folder itself.** Unlike `/add --project`, a
`sandbox.yml` `project:` deployed with `nanosb apply` (or the desktop's
*Import sandbox.yml*) is mounted directly at the project's `mount_point`: no
clone and no `nanosb/<id>` branch are set up, whatever `workspace.mode` says,
so the agent edits your folder and there is nothing to `/sync` or `/apply`.
That holds on macOS, Linux and Windows. The one exception: on Windows a git project
with `workspace.mode: isolated` **written in the file** is cloned to the sandbox's own
disk. (The TUI's own panels from a `sandbox.yml` follow `workspace.mode` on every
system: `isolated`, their default, clones like `/add --project`, `shared` mounts the
folder.)

On Windows the clone or folder is shared into the sandbox the same way. Files on NTFS are slower
with many small files, and watchers in the sandbox do not see changes made on
Windows; see [`docs/windows.md`](docs/windows.md#project-workspaces).

Agent changes stay in the sandbox clone until you review them. From the TUI:

```
/diff [--stat]     # show what the agent changed vs the base commit
/status            # branch, dirty files, sync state
/sync [--dry-run]  # fetch agent commits to refs/nanosb/<id> in the source repo
                   # (/sync now: every sub-repo of a multi-repo project, reported per repo)
/discard           # reset the clone to its base commit
```

The source repo is **read-only to nanosb**: no branches are created in it and
changes are never written to `refs/heads/*` — you review and apply them yourself
(`git fetch origin refs/nanosb/<id>` or the equivalent). A non-git project
directory is not cloned: the agent works in it directly (see above).

The host ignores git settings a sandbox wrote in its clone: it reads the
branches, the index and the objects into a git directory of its own and works
there. A clone whose `.git` is not one git makes (links in it, another
repository behind it) is not touched: it is kept, and the message says why. A
repository the agent made inside the clone is saved only as a link, as git
does, so a clone with one whose work is nowhere else is kept too. The clone has
object files of its own, so nothing written there reaches your repository.

**This protects clones only.** Where a sandbox works in your folder itself
(`nanosb apply`, a folder without git, `workspace.mode: shared`), its agent can
change everything in it, the project's real `.git` included: its settings, its
hooks, its branches. git, and any program that runs git, obeys those the next
time you use it there. Use a clone for an agent you don't trust with that.

A sandbox that is still being started when its panel is killed or the TUI is left
(`/kill`, `/destroy`, `/quit`) is stopped too, also while it still waits for the
sandbox's last run to end, and the clone made for that start is removed; what can't be undone is named.

At teardown (`/kill`, `/destroy`) each clone is
auto-committed, its branch fetched back to `refs/nanosb/<id>`, and the clone removed.
When a sandbox ends by itself its work is saved there too, but the clone stays: `/restart`
goes on in it. A panel that joined a sandbox which another program started (the desktop
app, another TUI) leaves that sandbox's clone as it is at `/quit` and `/destroy`, and names
it; only `/kill` saves and removes it,
and asks first if git ignores files there: those are not saved, and go with the clone. If the agent
left a clone on another branch or a detached HEAD with commits the branch
lacks, that HEAD is saved too, under a new `refs/nanosb/<id>-moved-<n>` (never
an existing ref), and the kill message says so. So is the HEAD of a clone whose
branch the agent renamed or deleted, and every other branch and stash with
commits of its own (1,000 at a time; trying again saves the next), and what is
not committed in extra git worktrees inside the clone; the message names each
ref. The ref `refs/nanosb/<id>` always holds the last sandbox's work: other work
that was there, of an earlier sandbox with the same branch name or from before
the agent rewrote its branch, is kept as `refs/nanosb/<id>-moved-<n>`. The
agent's tags never become yours. A clone whose work could not
be saved (its project was moved, the disk is full) is kept, with its panel, and
the message names its path and why. The other repositories of a multi-repo
project are still saved; the clone goes as a whole, once all of them are.
`/kill` tries again;
`/kill --keep-clone` (in the desktop app *Close pane, keep the clone* and
*Remove, keep the clone*) goes on without saving. Nothing removes such a clone
any more but `nanosb cleanup`, which saves it first;
`nanosb cleanup --clone <path>`, run in the project folder (or with
`--project`), does that for one clone, also after the project was moved. A save
has limits (15 minutes, 4 GB of memory, 4 GB for a file, 64 GB in all), since a
clone holds what the agent made it hold: one that hits them is kept, and
`--no-limits` with `--clone` saves it without them.

Files in **Git LFS** are saved with their content, which goes to the project's
own LFS store (`lfs.storage`, else `.git/lfs`); `git-lfs` is not needed for that.
A new clone gets the contents the project has, those of the project's other
branches too when the sandbox's commits point to them: where the file system
can share them (APFS, Btrfs, XFS) all of them, elsewhere up to 2 GB (each is
stored twice there: in the file and in the clone's LFS store), and a line names
the rest. A content that neither the clone nor the project has is no reason to
keep the clone: the message names the file. `/apply` runs `git lfs checkout`
(with your git-lfs) for the files that came, or says what to run. On Windows,
where a sandbox has its own copy of the repository, every stop and kill commits
what is not committed yet and brings its branches and their contents to the
project (see `docs/windows.md`); a message names any content that did not come.
Merge such work, or give it a branch (`git branch <name> refs/nanosb/<id>`),
before you run `git lfs prune`: after some days that removes content which only
`refs/nanosb/*` points to.

The clone is saved only once the sandbox has stopped, so
what its agent writes until then is on the branch; if it does not stop in time
(15 s in the TUI, 30 s in the desktop app) the panel and the clone stay and a
message says so. The copy of a folder that is not a git repository is never
deleted: the message names its path. `nanosb cleanup` skips a clone a sandbox works in
that runs or is being started, also one that was started while its work was being saved, and
one that several do (a fork), also when they are stopped,
as they could not start without it: it names one to remove first (`nanosb rm`
leaves the clone). When it takes the clone of a single stopped sandbox, it says
(also with `--dry-run`) that this sandbox can't be started any more. `nanosb gc` skips every clone a sandbox still works in.

`nanosb cleanup` and `nanosb gc` save each leftover clone the same way
before removing it: uncommitted changes are auto-committed and the
sandbox's own branch is fetched to `refs/nanosb/<branch>`, where a recreate
resumes it. That branch is the one the sandbox's saved config labels
(`nanosb.branch`), else the automatic `nanosb/<id>`. The ref is only created
or moved forward: one holding other work is never written (the branch is
saved under a new `refs/nanosb/<branch>-moved-<n>` instead, and a line says
so). A HEAD the agent moved off that branch is saved under a new `-moved-<n>`
ref too; a clone whose branch nothing names has its HEAD saved under
`refs/nanosb/<id>-moved-<n>`. Neither command ever writes a ref named after
the clone's HEAD (`refs/nanosb/main` may be another sandbox's work). Each
sub-repo of a multi-repo clone is saved on its own, and a clone whose work
could not all be saved is kept whole and listed ("Kept: …"). `nanosb gc` also leaves alone every clone a saved session
or a desktop pane (`$NANOSB_HOME/desktop/workspace.json`) holds (it skips
clone collection when that file cannot be read), and finds each clone's
project from its `origin` only when the clone sits in that project's own
clones folder. It leaves a clone you chose to keep, and says so.
A new sandbox never writes over a clone that is there: its own takes the next
free name (`<id>-2`).

Project clones live in `$NANOSB_HOME/clones/<hash>/<id>` (default
`~/.nanosandbox/clones`), the folder `nanosb gc` and `/disk` read.

With a custom `NANOSB_HOME`, `~/.nanosandbox` is another home, and is only ever
read. v0.3.0 kept clones, TUI sessions and settings there in spite of a
`NANOSB_HOME`, so:

- `nanosb sessions` lists the sessions it left, and `nanosb -r` / `--session <id>`
  go on in a copy of the session and its clones under `$NANOSB_HOME`. It is refused
  while a sandbox of either home runs in such a clone. `/destroy` removes the copy.
- `nanosb gc`, `nanosb cleanup` and the desktop app leave its clones, whose sandboxes
  they can't see, and name the command that handles them there:
  `env -u NANOSB_HOME nanosb gc` (or `cleanup`), or for one that a saved session goes on
  in `env -u NANOSB_HOME nanosb --session <id>`, then `/destroy`. A sandbox that works in
  one of them is not started again; resume its session.
- `projects.json`, `config.toml` and `agent_defaults.yaml` there are read as long as
  `$NANOSB_HOME` has none (or the `agent_defaults.yaml` that the installer put there).

Housekeeping: `/disk` shows state usage and `/gc` reclaims dead supervisor dirs,
both under `$NANOSB_HOME` (default `~/.nanosandbox`); `/gc` checks each
sandbox's liveness in the same directory it would remove, and `nanosb gc` /
`nanosb cleanup --dry-run` reclaim disk without touching session-referenced
clones.

`/gc`, `nanosb gc` and the desktop app's `/gc` share one fail-safe liveness
rule: a sandbox dir is removed only with positive evidence that its
supervisor is gone, and never while its `control.sock` answers. That is one
of:

- **stopped** — a parseable `state.json` in a terminal state (`stopped` /
  `error`), and either no `control.sock` file or one that, like the dir, has
  not changed for 10 minutes. One that is being started again (a start under
  way, or a `.reserving` admission marker younger than 10 minutes) is kept;
- **crashed** — a parseable `state.json` still in `starting` / `running`, the
  dir (and any `control.sock` file) unchanged for 10 minutes, and the
  supervisor provably dead: it started before the host's last boot (`sysctl
  kern.boottime` on macOS, `btime` in `/proc/stat` on Linux — so a reused PID
  cannot keep it), or its `supervisor_pid` no longer exists;
- **never started** — no `state.json`, no `control.sock` file, no
  `.reserving` admission marker younger than 10 minutes, and the dir unchanged
  for 10 minutes (a create that failed).

Anything else is kept: an unreadable or unparseable `state.json`, a
non-terminal state whose PID still exists in the same boot (or has none), an
age or `lstat` that cannot be read. **Behaviour change:** crashed sandboxes
and never-started dirs used to be kept forever (and each one disabled
`nanosb gc`'s clone cleanup); they are now collected once the 10-minute grace
period has passed. An admission rejection no longer leaves a
`config.json`-only dir behind (the budget is checked before any file is
written). `nanosb gc` also skips clone cleanup while any sandbox dir may be
live by this rule, reports each dir it fails to remove, and exits non-zero
when any removal failed. A dir gc keeps but that you know is dead is removed
explicitly with `nanosb rm <name>` (it refuses while the control socket
answers or the owner PID is alive; `-f` stops it first).

Other TUI commands: `/logs [n]` (console tail), `/activity [n]` (last n
recorded activity events and detector findings; the sidebar shows a `⚑N`
findings badge per sandbox), `/stop [n|name]` (stop a
sandbox, keep the panel), `/restart [n|name] [--discard-unsaved]` (re-boot it in place; the flag: make a stopped one again although its own disk has unsaved work, Windows),
`/reconnect` (re-attach the panel's terminal to its running agent session,
replaying the buffered screen; if the sandbox stopped, redeploy it from its
saved config first), `/pause` and `/resume` (freeze/thaw a running
sandbox), `/env KEY=VALUE` (set a variable of the panel's sandbox: it gets it when it
starts again, so the TUI offers to restart it, in the same project clone; `n` leaves
that to a later `/restart`), `/env` (list the variables, never their values),
`/exec <cmd>` (run in an exec-channel sandbox),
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
The desktop app bundles that same runtime bundle as Tauri sidecars/resources via
[`scripts/desktop/bundle-sidecars.sh`](scripts/desktop/bundle-sidecars.sh) (see
[`docs/desktop.md`](docs/desktop.md#packaging)).

## License

Apache-2.0
