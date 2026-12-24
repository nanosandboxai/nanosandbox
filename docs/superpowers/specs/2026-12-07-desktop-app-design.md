# Nanosandbox Desktop — Design

Date: 2026-12-07 · Status: approved · Epic: [nanosandboxai/nanosandbox#274](https://github.com/nanosandboxai/nanosandbox/issues/274) · Plan: `docs/superpowers/plans/2026-12-07-desktop-app.md` · Supersedes: `desktop/DESIGN.md` on
`feature/project-session-launcher-72` (see §9).

## 1. Intent

A native desktop app for Nanosandbox that does two jobs in one window:

1. **Agent cockpit** — everything the `nanosb` TUI does today: a grid of live
   agent terminals (Claude, Codex, Cursor, Goose, OpenCode, …) each running in its
   own microVM, with `/add`, focus, zoom, hide/show, reconnect, kill, env,
   uploads, branches/diff, MCP and skills.
2. **Management console** — a Docker Desktop–style view of what is running on the
   machine: sandboxes, images, volumes, snapshots, secrets, resource usage, logs.

Why: the TUI is powerful but only reachable from a terminal; a desktop app makes
Nanosandbox approachable for people who live in a GUI, and gives operators a
place to see and clean up everything the runtime owns.

### Goals

- Feature parity with the TUI's panel workflow (slash commands keep working via a
  command palette).
- **Minimal footprint:** small installer, low idle RAM, fast cold start.
- **Fastest terminal path:** keystroke → guest PTY → pixels with no extra hops,
  no per-byte JSON on the UI side, GPU-rendered terminal.
- Nanosandbox is the backend: the app never runs VMs itself.
- Closing the app never kills sandboxes; reopening reattaches.

### Non-goals (v1)

- ~~Windows: not supported (runtime is macOS + Linux only).~~ **Superseded** by
  [`2026-12-16-desktop-windows-design.md`](2026-12-16-desktop-windows-design.md):
  the desktop app now supports Windows 11 x64.
- Cloud sandboxes (protocol has `SandboxClient::cloud`; UI for it is later).
- A visual `sandbox.yml` editor beyond a "New sandbox from file" import.
- Replacing the TUI. Both front ends ship.

### Anti-goals (failure even if it "works")

- An Electron-class app (>150 MB, >300 MB idle RAM).
- A second implementation of runtime logic that drifts from the TUI/SDKs.
- A new daemon, HTTP server, or open TCP port added for the UI's sake.
- Desktop-only behavior the protocol can't express (violates the
  local/cloud/shim compatibility rule in `AGENTS.md`).

## 2. Constraints from the codebase

- **Protocol is the contract.** `crates/protocol` defines versioned NDJSON
  verbs with a `hello` handshake and capability list
  (`docs/runtime-capability-contract.md`). `crates/client::SandboxClient`
  implements every verb: lifecycle, `exec_pty` + `send_input`/`resize`,
  `logs_follow`, `metrics_stream`, `fs_*`, volumes, secrets, snapshots.
- **`nanosb-runtime` is the server.** A long-lived helper on
  `$NANOSB_HOME/helper.sock` (0600). Control-plane verbs are handled there;
  sandbox-scoped verbs are proxied to each sandbox's supervisor
  (`<sandbox_dir>/control.sock`). Supervisors outlive any client.
- **`exec_pty` is a supervisor capability, not a helper one.** Each
  supervisor advertises `exec`/`exec_pty` once its exec channel is up
  (`src/supervisor/proto.rs`); the helper's `hello` does not list `exec_pty`.
  So terminals connect with `SandboxClient::for_sandbox(name)` straight to
  `control.sock` — which is also one hop shorter than going via the helper.
- **The TUI does not use the protocol today.** It creates sandboxes in-process
  (`src/deploy.rs`: `deploy_plan_for` → `materialize_plan` →
  `spawn_supervisor`, partly backed by the FFI-free `crates/host::deploy`) and
  attaches with `runtime::exec::ExecClient` directly on `exec.sock`
  (`src/tui/terminal.rs::connect_exec_pty`). SSH is gone. The TUI already
  reattaches to live supervisors on start (`try_attach_supervisor`); quitting
  does not stop them (only `/kill` and `/stop` do).
- **`SandboxClient` is blocking (std I/O).** Streams need a dedicated thread
  each (or a thin async wrapper).
- **`sandbox` crate links libkrun** (`runtime` dep). The desktop must not link
  it; agent-aware spec building (agent registry, models/providers, project
  `git clone --local` mount) has to be reachable without FFI (see §5.4).
- **No image verbs** in the protocol at design time; DSK-11 added them behind
  the helper-only `images` capability (§5.5, `docs/protocol/protocol.md`).
- **PTY output is a UTF-8 `String` inside NDJSON** (`GuestEvent::Stdout {
  data: String }`), and `ExecPtySession::send_input` uses
  `from_utf8_lossy`. Throughput is fine, but multi-byte sequences split across
  chunks can be mangled. **DSK-6 spike result:** the lossy step is in the guest
  exec-agent (`guest/crates/exec-agent/src/main.rs`, `from_utf8_lossy` per
  4096-byte read); the host passes the string through unchanged, so a host-side
  `data_base64` field cannot recover the bytes and was not added. The fix is a
  guest-only, protocol-compatible change (carry incomplete UTF-8 between reads)
  tracked as a follow-up; the desktop bridge already carries split sequences
  correctly once the guest stops replacing them.
- **`ExecPtySession` is one blocking connection** where `send_input` waits for
  an ack while reading. The desktop needs a reader/writer split
  (`ExecPtySession::split()`), added to `crates/client`.
- **Supervisors are spawned by re-executing the current binary**
  (`current_exe() __supervise …`, `src/deploy.rs`). The shared create path must
  take the supervisor executable explicitly; the desktop passes its bundled
  `nanosb-runtime`, which also implements `__supervise`.

## 3. Approaches considered

| | Approach | Trade-off | Verdict |
|---|---|---|---|
| **A** | **Tauri app is a protocol client of `nanosb-runtime`** (like the SDKs/shim) | Smallest, no new process, one contract shared with SDKs/cloud; features need protocol verbs first | **Chosen** |
| B | Link TUI internals into Tauri (old branch approach) | Fastest first demo; duplicates TUI logic, needed never-merged `*-core` crates, 3.5k-line `main.rs` | Rejected — drift |
| C | Resident daemon + HTTP/WebSocket API, UI as thin client (Docker Desktop model) | Shareable API; extra process, port/socket to secure, bigger footprint — and supervisors already give persistence | Rejected — footprint |

Chosen by the user: **A**.

## 4. Architecture

```
┌──────────────────────── Nanosandbox Desktop (one process) ───────────────────────┐
│  WebView (WKWebView / WebKitGTK)                                                 │
│  ┌────────────────────────────────────────────────────────────────────────────┐  │
│  │ Lit components · xterm.js + WebGL addon · tokens.css                       │  │
│  │  Workspace grid │ Sandboxes │ Images │ Volumes │ Settings │ ⌘K palette      │  │
│  └───────▲ invoke (JSON, small)          ▲ Channel<bytes> (binary, per pane)──┘  │
│          │                               │                                       │
│  Rust core (src-tauri)                                                           │
│  ┌────────────────────────────────────────────────────────────────────────────┐  │
│  │ commands.rs  — thin #[tauri::command] layer, typed DTOs (ts-rs generated)  │  │
│  │ store        — authoritative UI state: panes, layout, history, prefs       │  │
│  │ pty_bridge   — 1 thread/pane: exec_pty events → decode → Channel           │  │
│  │ watchers     — list poll / metrics_stream / logs_follow → events           │  │
│  │ agents       — shared FFI-free create path (see §5.4) + project clones     │  │
│  │ runtime_mgr  — find/provision/spawn nanosb-runtime, hello, capabilities    │  │
│  └──────────────────────┬─────────────────────────────────────────────────────┘  │
└─────────────────────────┼────────────────────────────────────────────────────────┘
                          │ NDJSON over Unix sockets: helper.sock for console verbs,
                          │ <sandbox>/control.sock direct for exec_pty/logs/metrics
                ┌─────────▼──────────┐
                │  nanosb-runtime    │  control plane (create/list/get/remove…)
                └─────────┬──────────┘  proxies sandbox-scoped verbs
           ┌──────────────┼──────────────┐
     ┌─────▼─────┐  ┌─────▼─────┐  ┌─────▼─────┐
     │supervisor │  │supervisor │  │supervisor │   detached; survive the app
     │ libkrun VM│  │ libkrun VM│  │ libkrun VM│   exec-agent over vsock → PTY
     └───────────┘  └───────────┘  └───────────┘
```

### 4.1 Process model

- One app process. No daemon of our own.
- `runtime_mgr` on startup: resolve `nanosb-runtime` the same way the SDK
  `ManagedRuntime` does (`NANOSB_RUNTIME_BIN` → `$NANOSB_HOME/bin` → `PATH` →
  bundled sidecar). If the socket is not answering `hello`, spawn
  `nanosb-runtime serve` detached. Check protocol version range and capability
  list; disable UI for missing capabilities rather than erroring.
- The app bundle ships `nanosb-runtime`, `gvproxy`, `libkrunfw`, `exec-agent`
  as Tauri sidecars/resources (same layout as the runtime bundle), signed with
  the hypervisor entitlement. If a newer runtime is already installed, prefer it
  when protocol-compatible.

### 4.2 Data paths

| Path | Mechanism | Why |
|------|-----------|-----|
| Commands (create, kill, list…) | `invoke` → Rust → `SandboxClient` | small JSON, typed result |
| Terminal output | `SandboxClient::for_sandbox(name).exec_pty` (supervisor `control.sock`) → bytes in Rust → `tauri::ipc::Channel<Vec<u8>>` → `xterm.write(Uint8Array)` | raw bytes into the WebView, no JSON/base64 on the JS side; coalesce to ≤ 1 frame/8 ms |
| Terminal input | xterm `onData` → `invoke('pty_input', {pane, bytes})` → `send_input` | keystrokes are tiny; batch paste |
| Resize | `ResizeObserver` → fit addon → `pty_resize` (debounced 50 ms) | |
| Lists / status | Rust watcher polls `list` (1 s while visible, 5 s hidden) + diffs → `app://sandboxes` event | protocol has no list-watch verb yet |
| Metrics | `metrics_stream` per visible sandbox → `app://metrics` | only for rows on screen |
| Logs | `logs_follow` with cursor → Channel | same as PTY |

### 4.3 State ownership

Rust `store` is the source of truth for panes/layout (same rules as the TUI's
`App`); the frontend renders snapshots and sends intents. Runtime state
(sandboxes, volumes…) is always re-read from the protocol, never cached as truth.
Pane ↔ sandbox mapping is persisted (`$NANOSB_HOME/desktop/workspace.json`) so
reopening the app rebuilds the grid and reattaches every live sandbox.

`workspace.json` (`version: 1`) holds `{ panes: [{ id, sandbox, agent,
display_name, mode, model, project, branch, project_clone }], focused, zoomed,
hidden }`; `project_clone` is the pane's `ProjectMount` in saved form, so
`/kill` after a relaunch still tears the clone down. It is written atomically
(tmp + fsync + rename, debounced 250 ms, flushed on exit). A corrupt or
unknown-version file is moved to `workspace.json.bak` and the app starts empty.
On launch every pane waits ("Waiting for runtime") until the runtime answers;
then a running sandbox reattaches, a stopped one shows as exited, and one that
is gone is dropped. Clones of the known projects (saved panes,
`desktop/recent.json`) whose sandbox no longer exists and that no pane or
saved TUI session references are torn down, and the result is shown as a
notice.

## 5. Components

### 5.1 Frontend

Stack (carried over from the old branch, user may override): **Tauri 2, Lit
web components, Vite, vanilla TS, xterm.js + `@xterm/addon-webgl` + fit +
unicode11 + web-links**. No React/Vue — keeps bundle small (<300 KB JS gz
excluding xterm).

Screens (see sketches in `desktop/design/sketches/index.html` — the binding
visual spec; side-by-side parity screenshots and the remaining differences are
in `desktop/design/parity/`):

- **Shell:** 52 px icon rail (Workspace, Sandboxes, Images, Volumes, Secrets,
  Settings; running-count badge on Sandboxes), 38 px title bar (macOS overlay
  title bar with the traffic lights, project switcher, ⌘K search, New agent),
  24 px status bar (runtime + protocol version with a connection dot,
  running/starting counts, host CPU/RAM from `host::capacity`, admission
  headroom — values the runtime does not report yet show as "—"). Inter and
  JetBrains Mono are bundled (`desktop/src/assets/fonts`), never fetched.
- **Workspace** (home): TUI grid parity — auto-tiling 1/2/2×2/3×2…, pane header
  (agent, name, sandbox id, branch, status dot, ⋯ menu), zoom (⌘⏎), hide,
  focus ring, headless panes show streamed output read-only. Right drawer:
  modified files (`git status` of the clone), MCP, skills.
- **Sandboxes:** table (name, agent/image, state, CPU, RAM, ports, project,
  uptime) with bulk actions; row → detail drawer with tabs Overview, Logs,
  Files (fs_list/read, preview ≤ 1 MiB; drag-drop or Upload… streams host
  files with `fs_write_stream` — the app opens each with `O_NOFOLLOW`, skips
  symlinks inside dropped folders and applies the TUI's 100 MB per-file
  limit, so the runtime never resolves a host path), Snapshots, Env/Secrets
  (names only; values go one way, into the runtime). Each tab is hidden when
  the runtime lacks its capability. "Open terminal" sends it to the Workspace.
- **Images / Volumes:** tables. Images lists, pulls (streamed progress,
  cancellable), removes and prunes through the §5.5 verbs, and shows a
  "needs the images capability" banner when the runtime does not advertise them.
  The helper serves volume verbs through a sandbox's supervisor, so the
  Volumes view lists through the first running sandbox (and says so when none
  runs).
- **New agent sheet:** agent picker → model (from provider catalog) →
  project + branch → resources/permissions → env/secrets → Create. Equivalent to
  `/add` flags; shows the generated command line for copy.
- **⌘K palette:** every `HELP_ENTRIES` slash command plus navigation; typing
  `/` in any focused-pane footer input opens it pre-filled (TUI muscle memory).
- **Auth URLs:** URLs detected in PTY output (TUI's `extract_urls`) open in the
  system browser via `tauri-plugin-opener`; a toast offers "copy code".

### 5.2 Rust core (`desktop/src-tauri`)

Modules as in the diagram. Commands are thin: validate → call `SandboxClient`
or `store` → return DTO. DTOs live in one `dto.rs` and generate TS types with
`ts-rs` so the IPC contract can't drift. Target: no file > 600 lines.

### 5.3 Command parsing parity

The TUI's slash parser lives in `src/tui/commands.rs` (inside the CLI crate).
Extract the **pure parser + `HELP_ENTRIES`** into a small FFI-free crate
(`crates/commands`) used by both the TUI and desktop, so the palette and the TUI
accept identical syntax. Only parsing moves; execution stays per front end.

### 5.4 Agent-aware spec building

`/add claude --project . --model …` today runs `src/deploy.rs`
(`deploy_plan_for` → `materialize_plan` → `spawn_supervisor`) inside the CLI
crate, using `sandbox` (agent registry, providers, project clone lifecycle),
which links libkrun. The desktop must create agent sandboxes through the **same
code path as the TUI** without linking libkrun. **Decided by the user: (i).**

- **(i) Shared host library — CHOSEN** (fastest to ship, reuses the tested TUI
  path, no contract change; runtime speed is identical since VM boot dominates
  create and terminals use `control.sock` either way). Move `deploy_plan_for`,
  `materialize_plan`, `spawn_supervisor` and the project-clone
  setup/teardown from `src/deploy.rs` / `src/project.rs` into the FFI-free
  `crates/host` (which already owns `stage_exec_agent`,
  `prepare_supervisor_spawn`, `wait_for_exec_channel`), splitting the FFI-free
  parts of `sandbox` (agents registry, providers, plan types) behind a feature
  gate. TUI and desktop both call it; the TUI's behavior is unchanged (import
  path only). No protocol change. The desktop still uses the protocol for
  everything after creation (attach, logs, metrics, fs, volumes…).
- (ii) Protocol-native agents. Extend the helper's `create` to accept agent
  sandboxes (agent plan, model, project mount, boot env in `SandboxSpec`) and
  migrate the TUI onto `create` + `exec_pty`. Purest "one contract", but a
  `SandboxSpec` schema change that pulls in the cloud node agent and shim, plus
  a TUI rewrite of its create/attach path with full Rust TUI test coverage.

Phase 0 spike either way: confirm the plan → supervisor spawn path can be made
FFI-free (where `sandbox` touches `runtime` beyond `runtime-config`).

#### Spike result (DSK-0): FFI-free create path

Verdict: **feasible with a feature gate; no blocker.** Experiment (reverted, not
committed): `runtime` made `optional = true` behind `vm = ["dep:runtime"]`
(default on), then `cargo check -p sandbox --no-default-features`. The first
attempt gave 64 errors across 8 files, all `unresolved runtime`/type-inference
fallout from it. After the edits below, `cargo check -p sandbox
--no-default-features` and `cargo test -p sandbox --no-default-features`
(307 tests) pass, `cargo tree` shows no `libkrun-sys` or `runtime` crate, and
`cargo check -p sandbox -p nanosb-cli` (default features) still builds.

Classification: (a) swap to `runtime_config` (it already exports `Mount`,
`MountType`, `NetworkConfig`, `NetworkMode`, `NetworkScope`, `PortMapping`,
`ProjectConfig`, `RegistryConfig`, `RuntimeMode`, `SandboxConfig`,
`WorkspaceMode`, `ExtraMount`, `ConsoleSpec`); (b) gate behind `vm`; (c) needs
a move.

| Site | Uses | Class |
|------|------|-------|
| `lib.rs:31` re-export block | `Mount, MountType, NetworkConfig, NetworkMode, NetworkScope, PortMapping, ProjectConfig, RegistryConfig` | (a) |
| `lib.rs:31` re-export block | `ImageManager, ImageRef, OciBundle, ProgressFn, PulledImage, Runtime, SandboxInfo, SandboxRegistry, SandboxStatus` | (b); note `ImageRef` is **not** in `runtime-config` (defined in `runtime::image`), so it is gated, not (a) |
| `lib.rs:43` `handle_boot_vm_subprocess`, `lib.rs:47` `validation` | boot/prereq FFI | (b) |
| `lib.rs` `pub mod agent_sandbox`, `pub mod sandbox`, `Sandbox` alias | `AgentSandbox`, `Sandbox` (`agent_sandbox.rs`, `sandbox.rs`, 40+ errors) | (b) |
| `error.rs:26` | `Error::Runtime(#[from] runtime::Error)` | (b) variant gated |
| `config/file.rs:7` | `Mount, MountType, NetworkConfig, NetworkMode, NetworkScope, PortMapping, ProjectConfig, SandboxConfig, WorkspaceMode` | (a) |
| `config/mod.rs:416,454,514` | `SandboxConfig`, `ProjectConfig` | (a) |
| `deploy/mount_planner.rs:63-67` (+ tests) | `Mount`, `MountType` | (a) |
| `deploy/mod.rs:200`, `session.rs:435` (tests) | `SandboxConfig` | (a) |
| `project.rs:1917,1920` (+ test) | `Mount` | (a) |
| `sandbox.rs:468` `setup_project_mount` | `ProjectMount` + `runtime::Error::SandboxCreationFailed`, `ProgressFn`; called by the TUI at `src/tui/run.rs:1512` as `sandbox::sandbox::setup_project_mount` | (c) lives in a (b) module; must be moved or re-homed ungated (needs an FFI-free error type in place of `runtime::Error`) |

Without `vm`: `DeployPlanner::plan` and the whole `deploy` module,
`agents_registry`, `providers` and `project::ProjectMount` all compile
unchanged (no source edits needed in them beyond the (a) swaps above).

`src/deploy.rs` (`deploy_plan_for`, `materialize_plan`,
`extra_mounts_from_plan`) reaches no FFI-only item: it uses only
`runtime::config::*` (the `runtime-config` re-export) and the ungated
`sandbox::{deploy, AgentSandboxConfig, AgentType, ResolvedAgentConfig,
McpServerConfig, Permissions}`. It needs only its `runtime::config` paths
repointed to `runtime_config` when it moves into `crates/host`.

Findings that change Task 1/2 scope (neither is a blocker):

1. **`gateway` pulls `runtime` transitively.** `sandbox/crates/gateway/Cargo.toml`
   declares `runtime`, but no `gateway` source references it. Until that unused
   dependency is removed, `sandbox --no-default-features` still links
   `libkrun-sys` (verified with `cargo tree -i libkrun-sys`). Removing the line
   is sufficient. This must be part of Task 1.
2. **`setup_project_mount` (class c)** is the only real code move. Options:
   (A, recommended) move it to `project.rs` (ungated), returning
   `crate::error::Result` with a new ungated error variant (or
   `anyhow`), keep a `#[cfg(feature = "vm")]` wrapper in `sandbox.rs` mapping
   to `runtime::Error`, and repoint `src/tui/run.rs:1512`; (B) leave it in the
   gated module and have `crates/host` reimplement the
   `detect`/`setup`/`mount_config` sequence (duplicates logic, risks TUI/desktop
   drift; not recommended).
3. `SandboxInfo`, `SandboxStatus`, `SandboxRegistry` are gated with `vm`;
   host-side code must use the protocol types instead (as `crates/host`
   already does).

### 5.5 Protocol additions (additive, capability-gated)

Required for full console parity; each lands in `crates/protocol`, the helper,
`docs/protocol/*`, and SDK conformance per AGENTS.md rules:

- `images` capability: `image/list`, `image/pull` (streamed progress),
  `image/remove`, `image/prune`. **Landed (DSK-11)** as the wire verbs
  `image_list` / `image_pull` / `image_remove` / `image_prune`, advertised by
  the `nanosb-runtime` helper only; protocol version unchanged (additive).
- `watch` capability (nice-to-have): `list_watch` streaming state changes, to
  replace polling.
- Optional `pty_binary` capability: raw length-prefixed PTY frames on a side
  socket, only if measurement in §6 shows base64 NDJSON is the bottleneck.

The app works without them (Images shows the "Preview — needs the images
protocol capability" banner and lists nothing).

## 6. Performance budget

| Metric | Target |
|---|---|
| Installer (macOS arm64 dmg, incl. runtime sidecars) | ≤ 40 MB |
| App binary (excl. runtime) | ≤ 15 MB (superseded: raised to ≤ 25 MB on macOS / Linux and ≤ 22 MB for the Windows exe; see `docs/desktop.md`) |
| Idle RSS, app with 4 panes (excl. VMs) | ≤ 150 MB |
| Cold start to interactive shell | ≤ 400 ms (runtime already up) |
| Keystroke echo latency added by app | ≤ 5 ms p95 |
| Sustained PTY throughput (`cat` large file) | ≥ 20 MB/s, UI stays 60 fps |

Measure with a bench harness (`yes | head -c 200M` in guest) before considering
`pty_binary`.

## 7. Testing

- Rust: unit tests for `store` (layout/grid parity with TUI tests), DTO
  round-trips, `pty_bridge` coalescing, against `crates/client`'s `testserver`.
- Frontend: Vitest for components; Playwright against `vite` with a mocked
  `invoke` layer for screen flows.
- E2E (opt-in, like `tui::vm_test`): real runtime → create → attach → type →
  kill, driven through Tauri's WebDriver.
- TUI regression: shared `crates/commands` keeps `src/tui/tests.rs` green.

## 8. Repo layout & delivery

```
desktop/
  package.json  vite.config.ts  index.html
  src/            Lit components, styles/{tokens,fonts}.css, assets/fonts, ipc/ (client + generated types; the Playwright IPC stub lives in e2e/support)
  src-tauri/      Cargo.toml (workspace member), src/{main,commands,store,pty_bridge,watchers,agents,runtime_mgr,dto}.rs
  design/sketches/ HTML sketches (binding visual spec)
  design/parity/   sketch-vs-app screenshots + remaining differences
```

`desktop/src-tauri` joins the root Cargo workspace and versions from `VERSION`
(`scripts/set-version.sh` must learn `desktop/package.json` +
`tauri.conf.json`). Release: new `desktop` job in `release.yml` producing
signed/notarized `.dmg` (macOS) and `.AppImage`/`.deb` (Linux).

Phases:
1. Shell + runtime_mgr + Sandboxes list + attach one terminal (proves the data path, budget check).
2. Workspace grid parity + palette + `crates/commands` extraction + New agent sheet (§5.4).
3. Detail drawer (logs, files, snapshots, secrets), Volumes.
4. Protocol `images` verbs + Images view; packaging/signing; docs (README, web docs).

## 9. Relation to prior work

`feature/project-session-launcher-72` (Tauri 2 + Lit + xterm.js, based on 0.2.0)
is the visual and UX reference: keep its tokens (coral `#F05454` on warm
near-black, Inter + JetBrains Mono), keymap parity table, and the
project/session launcher idea. Do **not** merge its backend: it depends on
`command-core`/`pane-core`/`terminal-core`/`upload-core`, which never reached
main, and talks SSH. Port design docs selectively; mark that branch's
`desktop/DESIGN.md` superseded by this document.

## 10. Calls made by the designer (correct if wrong)

- **Close ≠ kill.** Quitting the app leaves sandboxes running and reopening
  reattaches — matches the TUI's existing `try_attach_supervisor` behavior.
  `/kill` stops the supervisor and tears down the project clone.
- **Project-clone teardown** (auto-commit, fetch branch back, remove clone)
  runs from the shared host code on `/kill`; on launch the desktop reconciles
  orphaned clones whose sandbox is gone; `nanosb cleanup` stays the manual
  fallback. No protocol change.
- **One helper per `$NANOSB_HOME`, shared by all front ends.** The desktop
  reuses a running `nanosb-runtime` if its protocol version is in range;
  otherwise it shows "runtime x.y incompatible — upgrade" and never kills
  another client's helper. It only spawns the bundled helper when none is
  listening. The helper is needed only for console verbs (list, volumes,
  secrets, snapshots); terminals go straight to `control.sock`.
- **Signing:** dev builds ad-hoc sign the sidecars with the hypervisor
  entitlement (as `scripts/codesign-and-run.sh` does); a Developer ID +
  notarization identity is a prerequisite for phase 4 only, not phase 1.
- **Frontend stack** kept from the old branch (Lit + Vite + xterm.js); visual
  tokens kept, glow toned down for a more minimal look.

## 11. Left to the builder

- Exact module split inside `src-tauri`, threading vs. async wrapper for
  `SandboxClient` streams.
- Feature-gate vs. new crate for §5.4.
- Polling intervals and coalescing constants (within §6 budgets).
- Icon set, empty states, and copy.
