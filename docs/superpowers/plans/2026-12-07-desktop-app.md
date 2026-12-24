# Nanosandbox Desktop Implementation Plan

> **Status:** implemented on the desktop branch (`claude/desktop-ui-tauri-design-8b02b8`) for 0.4.0. The checkboxes below were not ticked as the work went.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Ship a Tauri 2 desktop app that gives the TUI's agent-panel workflow and a Docker-Desktop-style sandbox console in one window, backed by the Nanosandbox runtime.

**Architecture:** The app is one process: a WebView (Lit + xterm.js) over a thin Rust core. Agent sandboxes are created through a shared FFI-free create path moved from the CLI into `crates/host` (the TUI calls the same code). After creation, everything is protocol: terminals/logs/metrics via `SandboxClient::for_sandbox` on each supervisor's `control.sock`; console verbs (list, volumes, secrets, snapshots, images) via the shared `nanosb-runtime` helper on `helper.sock`.

**Tech Stack:** Rust 2021, Tauri 2, `ts-rs`, Lit 3, Vite, TypeScript, xterm.js 5 + `@xterm/addon-webgl` / `addon-fit` / `addon-unicode11` / `addon-web-links`, Vitest, Playwright.

**Spec:** `docs/superpowers/specs/2026-12-07-desktop-app-design.md` (read it first).

**GitHub:** Epic [nanosandboxai/nanosandbox#274](https://github.com/nanosandboxai/nanosandbox/issues/274), sub-issues #275–#287 (DSK-0 … DSK-12; see §Issue map).

## Global Constraints

- Rust edition 2021; match surrounding style. `cargo fmt --all` and `cargo clippy --workspace -- -D warnings` clean.
- Never suppress errors (`unwrap_or_default` hiding failures, `as any`, `@ts-ignore`).
- The desktop crate must **not** depend on `runtime` (libkrun FFI). Verify with `cargo tree -p nanosb-desktop -e normal | grep -c '^.*runtime v'` → only `runtime-config`.
- TUI behavior unchanged by the refactors; `cargo test -p nanosb-cli` stays green in every task that touches `src/`.
- Every TUI-touching change keeps/updates Rust tests in `src/tui/tests.rs` (AGENTS.md).
- Protocol changes are additive and capability-gated; update `docs/protocol/protocol.md`, `crates/protocol`, the helper, and SDK conformance together.
- Single version source: `VERSION`; `scripts/set-version.sh` must also rewrite `desktop/package.json` and `desktop/src-tauri/tauri.conf.json`.
- Docs move with the code: README, `docs/**`, AGENTS.md layout table, and web docs (`nanosandboxai/nanosandbox.github.io`) for user-visible surfaces.
- Performance budgets (spec §6): installer ≤ 40 MB (macOS arm64, incl. sidecars); app binary ≤ 15 MB (superseded: ≤ 25 MB on macOS / Linux, ≤ 22 MB Windows, `docs/desktop.md`); idle RSS ≤ 150 MB with 4 panes; cold start ≤ 400 ms with runtime up; added keystroke echo ≤ 5 ms p95; PTY ≥ 20 MB/s at 60 fps.
- No libkrun fork change is required by this plan. If any task ends up touching boot/guest-init/vsock, follow the AGENTS.md libkrun-fork procedure first (a local checkout of the fork `nanosandboxai/libkrun`, branch `nanosandbox`; note the local checkout must `git fetch` — it does not yet contain the pinned `LIBKRUN_SHA` `a35080e9`).

## Review Focus

1. **App relaunch while sandboxes run** — reopening must rebuild the grid from `workspace.json` and reattach every live sandbox; a sandbox that died meanwhile shows as `exited`, never a hung pane. Tests in Task 8.
2. **Helper version mismatch / helper started by TUI** — the desktop must reuse a compatible helper and show an "incompatible runtime" banner for an out-of-range one, never kill or replace it. Tests in Task 4.
3. **Multi-byte output split across chunks** (emoji, CJK, box-drawing in agent TUIs) — must render intact. Tests in Task 6.
4. **Huge output bursts** (`cat` of a 200 MB file) — UI stays responsive, no unbounded memory growth in the bridge. Tests in Task 6.
5. **`/kill` on an agent with a dirty project clone** — work is auto-committed and fetched back to the source repo before the clone is removed, exactly like the TUI. Tests in Task 7.

---

## File structure

```
crates/host/src/
  agent/mod.rs          NEW  re-exports; module doc
  agent/plan.rs         NEW  deploy_plan_for, materialize_plan, extra_mounts_from_plan (moved from src/deploy.rs)
  agent/spawn.rs        NEW  spawn_supervisor*(…, exe: &Path) (moved from src/deploy.rs)
  agent/project.rs      NEW  setup_project_mount (moved from sandbox::sandbox), teardown helpers
crates/commands/        NEW  slash-command parser + HELP_ENTRIES (moved from src/tui/commands.rs)
crates/client/src/client.rs   MODIFY  ExecPtySession::split()
sandbox/crates/sandbox/       MODIFY  `vm` default feature; runtime optional
src/deploy.rs, src/tui/commands.rs   MODIFY  become thin re-exports
desktop/
  package.json vite.config.ts tsconfig.json index.html
  src/main.ts
  src/ipc/{bindings/*.ts (generated), client.ts}
  src/components/{nsb-shell,nsb-rail,nsb-statusbar,nsb-workspace,nsb-pane,nsb-terminal,
                  nsb-sandboxes,nsb-sandbox-drawer,nsb-new-agent,nsb-palette,nsb-volumes,
                  nsb-images,nsb-toast}.ts
  src/styles/tokens.css (from sketches)
  src-tauri/Cargo.toml tauri.conf.json capabilities/default.json build.rs
  src-tauri/src/{main.rs, lib.rs, dto.rs, error.rs, runtime_mgr.rs, store.rs,
                 persist.rs, pty_bridge.rs, watchers.rs, agents.rs, commands/*.rs}
  tests/ (vitest + playwright)
```

---

### Task 0 (DSK-0): Spike — FFI-free agent create path

Throwaway-ish investigation that gates Tasks 1–2. Output is a short report appended to the spec §5.4.

**Files:** none committed except the report section.

- [ ] **Step 1:** On a scratch branch, make `runtime` optional in `sandbox/crates/sandbox/Cargo.toml` and compile `cargo check -p sandbox --no-default-features`; record every error site.
- [ ] **Step 2:** Classify each site: (a) re-export available from `runtime-config` (`ImageRef`, `Mount`, `NetworkConfig`, `ProjectConfig`, `PortMapping`, `RegistryConfig`…), (b) gate behind `vm` (`AgentSandbox`, `Sandbox`, `ImageManager`, `handle_boot_vm_subprocess`, `validation`), (c) needs a move (`setup_project_mount` in `sandbox.rs`).
- [ ] **Step 3:** Confirm `DeployPlanner::plan`, `agents_registry`, `providers`, `project::ProjectMount` compile without `vm`.
- [ ] **Step 4:** Write the findings (sites, classification, any blocker) into spec §5.4 "Spike result". If a blocker exists that a feature gate can't solve, stop and escalate with options before Task 1.
- [ ] **Step 5:** Commit the spec update: `docs: record FFI-free create-path spike result`.

### Task 1 (DSK-1): `sandbox` crate `vm` feature

**Files:**
- Modify: `sandbox/crates/sandbox/Cargo.toml` — `[features] default = ["vm"]`, `vm = ["dep:runtime"]`; `runtime = { …, optional = true }`.
- Modify: `sandbox/crates/sandbox/src/lib.rs` — `#[cfg(feature = "vm")]` on `agent_sandbox`, `sandbox`, `handle_boot_vm_subprocess`, `validation`, and the `runtime::` re-exports that only exist in `runtime`; re-export the rest from `runtime_config`.
- Move: `setup_project_mount` from `sandbox.rs` to `project.rs` (keep `pub use` in `sandbox.rs` under `vm` for source compatibility).
- Test: `sandbox/crates/sandbox/tests/no_vm.rs`

**Interfaces:**
- Produces: `sandbox` usable with `default-features = false`; `sandbox::project::setup_project_mount(config: &mut runtime_config::SandboxConfig, on_progress: Option<&ProgressFn>) -> Result<Option<ProjectMount>>` (same signature as today).

- [ ] **Step 1: Failing test** `no_vm.rs::plans_claude_without_vm` — builds an `AgentSandboxConfig` for `claude` with a temp dir and asserts `DeployPlanner::plan(...)` returns a plan whose `agent_command.binary == "claude"`. Gate file with `#![cfg(not(feature = "vm"))]`.
- [ ] **Step 2:** Run `cargo test -p sandbox --no-default-features --test no_vm` → FAIL (does not compile).
- [ ] **Step 3:** Apply the feature gate and move per Files.
- [ ] **Step 4:** Run `cargo test -p sandbox --no-default-features --test no_vm` → PASS; `cargo test -p sandbox -p gateway` → PASS; `cargo test -p nanosb-cli` → PASS.
- [ ] **Step 5:** Commit `refactor(sandbox): gate libkrun behind a default vm feature`.

### Task 2 (DSK-2): Shared create path in `crates/host::agent`

**Files:**
- Create: `crates/host/src/agent/{mod.rs,plan.rs,spawn.rs,project.rs}`; add `pub mod agent;` to `crates/host/src/lib.rs`.
- Modify: `crates/host/Cargo.toml` — `sandbox = { path = "../../sandbox/crates/sandbox", default-features = false }`.
- Modify: `src/deploy.rs` — delete moved bodies; `pub use nanosb_host::agent::{…}`; keep `spawn_supervisor*` wrappers passing `supervisor_exe()`.
- Test: `crates/host/src/agent/plan.rs` (unit), `crates/host/tests/agent_spawn.rs`.

**Interfaces:**
- Produces:
  - `nanosb_host::agent::deploy_plan_for(config: &sandbox::AgentSandboxConfig, sandbox_dir: &Path) -> anyhow::Result<(sandbox::deploy::DeployPlan, runtime_config::SandboxConfig)>`
  - `nanosb_host::agent::materialize_plan(sandbox_dir: &Path, plan: &sandbox::deploy::DeployPlan) -> anyhow::Result<()>`
  - `nanosb_host::agent::extra_mounts_from_plan(plan: &DeployPlan) -> Vec<runtime_config::ExtraMount>`
  - `nanosb_host::agent::spawn_supervisor_with_pid(exe: &Path, sp: &SupervisorSpawn) -> anyhow::Result<u32>` and `spawn_supervisor_foreground(exe: &Path, sp: &SupervisorSpawn) -> anyhow::Result<Child>`
  - `nanosb_host::agent::supervisor_exe_default() -> anyhow::Result<PathBuf>` — `NANOSB_BINARY_PATH` else `current_exe()` (today's behavior).
  - `nanosb_host::agent::create_agent(req: CreateAgent) -> anyhow::Result<CreatedAgent>` — orchestrates project mount → plan → materialize → reserve capacity → spawn → `wait_for_running` → `wait_for_exec_channel`. `CreateAgent { config: AgentSandboxConfig, name: String, exe: PathBuf, on_progress: Option<Box<dyn Fn(CreateStep) + Send>> }`; `CreateStep = Cloning | Planning | Booting | WaitingExec`; `CreatedAgent { name, pid: u32, project: Option<ProjectMount> }`.

- [ ] **Step 1: Failing tests** — move `src/deploy.rs` unit tests (e.g. `deploy_plan_forwards_model_to_agent_command`) to `plan.rs` unchanged; add `agent_spawn.rs::spawn_uses_explicit_exe` that passes a stub script path as `exe` which writes its argv to a file, and asserts argv starts with `["__supervise", "<name>", …, "--extra-mounts-json"]`.
- [ ] **Step 2:** `cargo test -p nanosb-host` → FAIL.
- [ ] **Step 3:** Move code; make `exe` explicit; implement `create_agent` by lifting the sequence the TUI runs in `src/tui/run.rs:1495-1660` (keep step order and timeouts: `SUPERVISOR_START_TIMEOUT_SECS`).
- [ ] **Step 4:** Point the TUI's spawn path (`src/tui/run.rs` ~1495) at `create_agent` with `supervisor_exe_default()`; no behavior change.
- [ ] **Step 5:** `cargo test -p nanosb-host` PASS; `cargo test -p nanosb-cli` PASS; `cargo tree -p nanosb-host -e normal | grep ' runtime v'` → empty.
- [ ] **Step 6:** Live check: `cargo build -p nanosb-cli` + codesign, run TUI `/add claude --project .`, panel connects. Note result in PR.
- [ ] **Step 7:** Commit `refactor(host): move agent create path into nanosb-host`.

### Task 3 (DSK-3): `crates/commands` — shared slash parser

**Files:**
- Create: `crates/commands/{Cargo.toml,src/lib.rs}`; add to workspace members.
- Modify: `src/tui/commands.rs` — keep execution; `pub use nanosb_commands::{parse, Command, HELP_ENTRIES, CommandHelpEntry, format_help}`.
- Test: move parser tests + `test_help_entries_are_all_recognized_commands` into the new crate.

**Interfaces:**
- Produces: `nanosb_commands::parse(input: &str) -> ParseResult` (identical enum to today), `HELP_ENTRIES: &[CommandHelpEntry]`, `complete(input: &str, ctx: &CompletionCtx) -> Vec<Completion>` where `CompletionCtx { panels: Vec<(usize, String)>, agents: Vec<String>, themes: Vec<String> }`, `Completion { insert: String, label: String, detail: String }`.

- [ ] **Step 1: Failing test** `complete_kill_lists_panels`: `complete("/kill ", ctx{panels:[(0,"claude"),(1,"codex")]})` returns labels `["claude","codex"]`; `complete("/k", …)` contains `/kill` and `/keys`.
- [ ] **Step 2:** `cargo test -p nanosb-commands` → FAIL.
- [ ] **Step 3:** Move parser; implement `complete` (prefix match over `HELP_ENTRIES` patterns, then argument completion by command).
- [ ] **Step 4:** `cargo test -p nanosb-commands -p nanosb-cli` → PASS.
- [ ] **Step 5:** Commit `refactor(tui): extract slash-command parser into nanosb-commands`.

### Task 4 (DSK-4): Desktop scaffold + `runtime_mgr`

**Files:**
- Create: `desktop/` per File structure (Vite + Lit + Tauri 2). `desktop/src-tauri` is a root-workspace member (`nanosb-desktop`, `version.workspace = true`).
- Create: `desktop/src-tauri/src/{main.rs,lib.rs,error.rs,dto.rs,runtime_mgr.rs,commands/app.rs}`; `desktop/src/components/{nsb-shell,nsb-rail,nsb-statusbar}.ts`; `desktop/src/styles/tokens.css` (copy tokens from `desktop/design/sketches/index.html`).
- Modify: `scripts/set-version.sh` + `scripts/test-set-version.sh` for `desktop/package.json`, `tauri.conf.json`.
- Modify: `crates/client/src/client.rs` — `SandboxClient::connect_with_timeout(socket, Duration)` if needed for the probe.

**Interfaces:**
- Produces (Rust): `runtime_mgr::RuntimeStatus { helper_socket: PathBuf, runtime_version: String, protocol_version: String, capabilities: Vec<String>, source: RuntimeSource /* Running | SpawnedBundled | SpawnedInstalled */, compatible: bool }`; `runtime_mgr::ensure(cfg: &RuntimeCfg) -> Result<RuntimeStatus, ApiError>`; `runtime_mgr::supervisor_exe(&RuntimeStatus) -> PathBuf`.
- Produces (IPC): `app_bootstrap() -> AppBootstrap { version, runtime: RuntimeStatus, host: HostCapacityDto }`; event `app://runtime` on status change.
- `ApiError { code: ApiErrorCode, message: String }`, `ApiErrorCode = RuntimeUnavailable | RuntimeIncompatible | NotFound | Conflict | Unsupported | Internal`. All DTOs `#[derive(Serialize, TS)] #[ts(export, export_to = "../src/ipc/bindings/")]`.

Resolution order (spec §4.1): `NANOSB_RUNTIME_BIN` → `$NANOSB_HOME/bin/nanosb-runtime` → `PATH` → bundled sidecar. Probe `helper.sock` with `hello` (500 ms timeout). Compatible = `nanosb_protocol::version_in_range(server, ">=1.0.0, <2.0.0")`.

- [ ] **Step 1: Failing tests** in `runtime_mgr.rs` using `nanosb_client::testserver`:
  - `reuses_running_compatible_helper` → `source == Running`, no spawn invoked (inject a spawner trait `Spawner` with a recording fake).
  - `incompatible_helper_is_reported_not_replaced` → server says `2.1.0`; `compatible == false`; fake spawner called 0 times.
  - `spawns_bundled_when_none_listening` → no socket; fake spawner called once with the bundled path; status `SpawnedBundled`.
  - `capabilities_are_exposed` → list contains `"lifecycle"`.
- [ ] **Step 2:** `cargo test -p nanosb-desktop runtime_mgr` → FAIL.
- [ ] **Step 3:** Implement `runtime_mgr` with `trait Spawner { fn spawn(&self, exe: &Path, socket: &Path) -> io::Result<()> }` (real impl: `Command::new(exe).args(["serve","--socket",socket]).spawn()` detached via `setsid`), then wait up to 3 s for `hello`.
- [ ] **Step 4:** Shell UI: rail, title bar, status bar bound to `app_bootstrap`; incompatible → full-width banner "Runtime x.y is incompatible with this app (needs protocol 1.x). Update Nanosandbox." Vitest `nsb-statusbar.test.ts::renders_runtime_version_and_capacity`.
- [ ] **Step 5:** `cargo test -p nanosb-desktop`, `npm --prefix desktop test`, `scripts/test-set-version.sh` → PASS. `npm --prefix desktop run tauri dev` opens the shell.
- [ ] **Step 6:** Commit `feat(desktop): scaffold Tauri app with runtime manager`.

### Task 5 (DSK-5): Sandboxes list + watchers

**Files:** `desktop/src-tauri/src/{watchers.rs,commands/sandboxes.rs}`, `desktop/src/components/{nsb-sandboxes,nsb-sandbox-drawer}.ts` (Overview tab only).

**Interfaces:**
- Produces (IPC): `sandboxes_list() -> Vec<SandboxRow>`; event `app://sandboxes` with `SandboxesPatch { upserted: Vec<SandboxRow>, removed: Vec<String> }`; `sandbox_action(name, action: "stop"|"kill"|"pause"|"resume"|"restart"|"remove") -> ()`; `metrics_subscribe(names: Vec<String>)` → event `app://metrics` `{ name, cpu_pct, mem_bytes, disk_bytes }`.
- `SandboxRow { name, image, agent: Option<String>, model: Option<String>, state: "starting"|"running"|"stopped"|"error"|"paused", exit_code: Option<i32>, ports: Vec<String>, project: Option<String>, branch: Option<String>, started_at_ms: Option<u64>, labels: BTreeMap<String,String> }`.
- Watcher: poll `list` every 1000 ms while window focused & Sandboxes visible, else 5000 ms; diff by `name` + state; emit patch only when non-empty.

- [ ] **Step 1: Failing tests** `watchers.rs::diff_emits_only_changes` (same list twice → empty patch; state flip → one upsert; disappearance → one removed) and `watchers.rs::interval_depends_on_visibility`.
- [ ] **Step 2–4:** FAIL → implement (pure `diff(prev, next) -> SandboxesPatch`) → PASS.
- [ ] **Step 5:** UI table + filter segments (All/Running/Stopped/Agents) + bulk "Prune stopped"; Vitest `nsb-sandboxes.test.ts::applies_patch_and_filters`.
- [ ] **Step 6:** Commit `feat(desktop): sandboxes view backed by protocol list`.

### Task 6 (DSK-6): PTY bridge + terminal pane (fast path)

**Files:**
- Modify: `crates/client/src/client.rs` — `ExecPtySession::split(self) -> Result<(PtyReader, PtyWriter)>` using `UnixStream::try_clone`; `PtyReader::next() -> Result<Option<GuestEvent>>`; `PtyWriter::{input(&mut self, &[u8]), resize(&mut self, u16, u16)}` fire-and-forget (acks are consumed and dropped by the reader). Add test in `crates/client` against `testserver`.
- Create: `desktop/src-tauri/src/{pty_bridge.rs,commands/pty.rs}`, `desktop/src/components/{nsb-terminal,nsb-pane}.ts`.
- Spike/maybe-modify: supervisor exec stdout encoding (`src/supervisor/*`), protocol `GuestEvent::Stdout` + optional `data_base64`, capability `pty_bytes`.

**Interfaces:**
- Produces (IPC): `pty_open(pane_id: u32, sandbox: String, cols: u16, rows: u16, on_data: Channel<Vec<u8>>) -> PtyHandle { pane_id }`; `pty_input(pane_id, data: Vec<u8>)`; `pty_resize(pane_id, cols, rows)`; `pty_close(pane_id)`; event `app://pty-exit { pane_id, code }`.
- Bridge: 1 reader thread per pane → `Utf8Carry` (keeps incomplete trailing UTF-8 bytes until next chunk) → coalescing buffer flushed when ≥ 64 KiB or 8 ms elapsed → `Channel::send`. Bounded: if the channel lags > 8 MiB, drop to 1 flush per 16 ms (never unbounded).
- Agent command for the pane comes from the sandbox's plan (`AgentCommand` stored by `create_agent` in `<sandbox_dir>/desktop-pane.json`), else `/bin/sh -l`.

- [ ] **Step 1: Spike** — run `printf '\xe2\x94\x80%.0s' {1..40000}` in a guest via `nanosb` and check whether the supervisor path mangles split sequences. If yes, add `data_base64: Option<String>` to `GuestEvent::Stdout` behind `pty_bytes` capability (supervisor sets it when the client hello requests it), update `docs/protocol/protocol.md` + schema + conformance. Record the result in the PR.
- [ ] **Step 2: Failing tests** `pty_bridge.rs`:
  - `utf8_carry_joins_split_sequence` — chunks `[b"a\xe2\x94", b"\x80b"]` → output bytes `"a─b"`.
  - `coalesces_small_chunks` — 1000×10-byte chunks within 8 ms → ≤ 2 sends.
  - `burst_memory_is_bounded` — 200 MB synthetic stream with a slow consumer → bridge buffer never exceeds 8 MiB.
  - `crates/client` `split_reader_writer_interleave` — writer sends input while reader blocks; both succeed.
- [ ] **Step 3–4:** FAIL → implement → PASS (`cargo test -p nanosb-client -p nanosb-desktop`).
- [ ] **Step 5:** `nsb-terminal`: xterm with WebGL (fallback canvas), fit + unicode11 + web-links; `on_data` → `term.write(new Uint8Array(buf))`; `onData` → `pty_input`; `ResizeObserver` → debounced 50 ms `pty_resize`. Auth-URL detection reuses the TUI's `extract_urls` logic ported to TS with its tests (`extract_urls.test.ts` mirrors cases in `src/tui/terminal.rs`), shows `nsb-toast` "Open in browser / Copy" (`tauri-plugin-opener`).
- [ ] **Step 6:** Bench: `desktop/bench/pty.md` procedure — `yes | head -c 200M` in guest; record MB/s and frame time; must meet ≥ 20 MB/s and keep 60 fps. Keystroke echo p95 measured via `performance.now()` around input→first output byte.
- [ ] **Step 7:** Commit (split: `feat(client): split exec pty session into reader/writer`, `feat(desktop): terminal pane over exec_pty`).

### Task 7 (DSK-7): Workspace grid, store, `/kill` with project teardown

**Files:** `desktop/src-tauri/src/{store.rs,commands/workspace.rs,agents.rs}`, `desktop/src/components/{nsb-workspace,nsb-pane}.ts`.

**Interfaces:**
- Produces (Rust): `Store { panes: Vec<Pane>, focused: usize, zoomed: Option<usize>, hidden: BTreeSet<u32> }`; `Pane { id: u32, sandbox: String, agent: Option<String>, display_name: Option<String>, mode: Interactive|Headless, status: Loading{step}|Connected|Exited{code}|Error{msg} }`; `grid_dims(visible: usize) -> (rows, cols)` — must equal `src/tui/grid.rs` for 1..=12 (shared via a test that calls both).
- Produces (IPC): `workspace_snapshot() -> WorkspaceSnapshot`; event `app://workspace`; `pane_focus(id)`, `pane_zoom(id)`, `pane_hide(id)`, `pane_show(id)`, `pane_kill(id)`, `command_run(input: String) -> CommandOutcome` (parses via `nanosb_commands::parse`, executes desktop-side equivalent; unsupported → `Unsupported` with message).
- `pane_kill`: stop supervisor via protocol `kill` → `ProjectMount::teardown()` (auto-commit, fetch branch back, remove clone) → remove pane.
- Side drawer + remaining TUI commands: `pane_changed_files(id) -> Vec<ChangedFile{ status: "M"|"A"|"D"|"R"|"?", path }>` (`git status --porcelain` in the clone, same as the TUI sidebar), `pane_diff(id) -> String` (`/diff`), `project_branches(project) -> Vec<String>` (`/branches`), `pane_env_list/pane_env_set` (`/env`, values masked), `pane_copy(id)` (xterm buffer → clipboard, `/copy`), `theme_set("dark"|"light"|"system")` (`/theme`; light tokens from the old branch's `tokens.css`), `pane_mcp(id)` / `pane_skills(id)` (from `sandbox.yml`, `/mcp list`, `/skills`). Every `HELP_ENTRIES` command maps to one of these or returns `Unsupported` with the reason — asserted by test `every_help_entry_is_handled`.

- [ ] **Step 1: Failing tests** `commands/workspace.rs::every_help_entry_is_handled` (iterates `HELP_ENTRIES`, none falls through to an unhandled arm); `store.rs`: `grid_matches_tui_for_1_to_12`, `hide_then_show_restores_order`, `zoom_toggles`, `focus_skips_hidden`; `agents.rs::kill_tears_down_dirty_clone` (temp git repo, clone via `ProjectMount`, write a file, call kill path with a fake protocol client; assert branch `nanosb/<id>` in source repo contains the commit and clone dir is gone).
- [ ] **Step 2–4:** FAIL → implement → PASS.
- [ ] **Step 5:** UI grid with pane headers (agent, short id, branch chip, model chip, status dot, ⤢ ⊖ ⋯), focus ring, keymap: ⌘1–9 focus, ⌘⏎ zoom, ⌘W hide, ⌘⇧K kill (confirm dialog), ⌘K palette. Vitest `nsb-workspace.test.ts::renders_2x2_for_four_panes`.
- [ ] **Step 6:** Commit `feat(desktop): workspace grid with TUI parity`.

### Task 8 (DSK-8): Persistence + reattach + orphan reconcile

**Files:** `desktop/src-tauri/src/persist.rs`.

**Interfaces:**
- `$NANOSB_HOME/desktop/workspace.json` = `{ version: 1, panes: [{ id, sandbox, agent, display_name, mode }], focused, zoomed, hidden }`, written atomically (tmp + rename) on every store change (debounced 250 ms).
- On startup: load → for each pane, `get(sandbox)`; `running` → `pty_open`; `stopped/error` → `Exited{code}`; `not found` → drop pane. Then reconcile orphaned clones in `.nanosb/worktrees/*` of recent projects whose sandbox is gone → teardown.

- [ ] **Step 1: Failing tests** `persist.rs`: `roundtrip_atomic_write`, `corrupt_file_starts_empty_and_backs_up` (`workspace.json.bak`), `restore_marks_dead_sandboxes_exited`, `restore_drops_missing_sandboxes`, `reconcile_tears_down_orphan_clone`.
- [ ] **Step 2–4:** FAIL → implement → PASS.
- [ ] **Step 5:** Commit `feat(desktop): persist workspace and reattach on launch`.

### Task 9 (DSK-9): New agent sheet + ⌘K palette

**Files:** `desktop/src-tauri/src/commands/{agents.rs,palette.rs}`, `desktop/src/components/{nsb-new-agent,nsb-palette}.ts`, recent projects store `$NANOSB_HOME/desktop/recent.json`.

**Interfaces:**
- `agents_catalog() -> Vec<AgentOption { name, label, providers: Vec<ProviderStatus { key, configured: bool }>, models: Vec<String>, default_model }>` from `sandbox::providers` + `agents_registry` (FFI-free after Task 1).
- `agent_create(req: NewAgentReq { agent, model, project: Option<PathBuf>, branch: Option<String>, name: Option<String>, headless_prompt: Option<String>, cpus, memory_mb, timeout_secs, permissions, use_env: Vec<String>, env_file: Option<PathBuf>, image: Option<String>, tag: Option<String>, run_as_root: bool }) -> u32 /* pane id */`; progress via `app://workspace` pane `Loading{step}` using `CreateStep`.
- `NewAgentReq::to_add_command(&self) -> String` — the equivalent `/add …` line; must round-trip through `nanosb_commands::parse` to the same fields.
- `palette_complete(input) -> Vec<Completion>` (delegates to `nanosb_commands::complete`) + navigation and sandbox search items.

- [ ] **Step 1: Failing tests** `to_add_command_roundtrips` (several field combos), `create_rejects_missing_provider_key` (claude without key/oauth → `ApiError{code: Conflict, message contains "ANTHROPIC_API_KEY"}` mirroring `src/tui/validation.rs`).
- [ ] **Step 2–4:** FAIL → implement (calls `nanosb_host::agent::create_agent` with `exe = runtime_mgr::supervisor_exe`) → PASS.
- [ ] **Step 5:** UI per sketch screens 3 & 4; Playwright (mocked invoke) `new-agent.spec.ts::submit_shows_loading_pane`, `palette.spec.ts::slash_k_lists_kill_and_keys`.
- [ ] **Step 6:** Commit `feat(desktop): new agent sheet and command palette`.

### Task 10 (DSK-10): Sandbox drawer (logs, files, snapshots, env/secrets) + Volumes

**Files:** `desktop/src-tauri/src/commands/{logs.rs,fs.rs,snapshots.rs,secrets.rs,volumes.rs}`, `desktop/src/components/{nsb-sandbox-drawer,nsb-volumes}.ts`.

**Interfaces:**
- `logs_follow(sandbox, cursor: Option<String>, on_line: Channel<Vec<u8>>) -> LogsHandle`, `logs_stop(handle)`.
- `fs_list(sandbox, path) -> Vec<FsEntry{name, kind, size, mtime_ms}>`, `fs_read(sandbox, path, max_bytes: u64 /* 1 MiB */) -> Vec<u8>`, `fs_upload(sandbox, host_paths: Vec<PathBuf>, dest: String)` (drag-drop, progress events `app://upload`), mirrors TUI `upload.rs` limits.
- `snapshot_{list,create,restore,fork,remove}`, `secret_{list,set,remove}` (values never returned to the UI), `volume_{list,create,remove}`.
- Every command checks the capability first → `Unsupported` if absent; UI hides the tab.

- [ ] **Step 1: Failing tests** per command module against `testserver`: `logs_follow_resumes_from_cursor`, `fs_read_caps_at_1mib`, `secret_list_never_contains_values`, `unsupported_capability_returns_unsupported`.
- [ ] **Step 2–4:** FAIL → implement → PASS.
- [ ] **Step 5:** UI tabs + Volumes table; Vitest snapshots of drawer tabs.
- [ ] **Step 6:** Commit `feat(desktop): sandbox detail drawer and volumes`.

### Task 11 (DSK-11): Protocol `images` capability + Images view

**Files:** `crates/protocol/src/{verbs.rs,hello.rs,types.rs}`, `src/bin/nanosb_runtime.rs`, `crates/client/src/client.rs`, `docs/protocol/protocol.md`, `docs/protocol/*schema*.json`, `crates/conformance`, SDK conformance fixtures, `desktop/src/components/nsb-images.ts`, `desktop/src-tauri/src/commands/images.rs`.

**Interfaces:**
- Verbs: `image/list -> Vec<ImageInfo{ reference, digest, size_bytes, pulled_at_ms, used_by: Vec<String> }>`, `image/pull { reference }` streamed `ImagePullProgress{ layer, current, total, done }`, `image/remove { reference, force: bool }` (error `Conflict` if used and not forced), `image/prune -> { removed: Vec<String>, freed_bytes }`. Capability `Capability::Images` advertised by the helper only.
- Client: `SandboxClient::{image_list, image_pull<F>, image_remove, image_prune}`.

- [ ] **Step 1: Failing tests** — protocol round-trip for each verb; helper unit test `image_remove_in_use_conflicts`; client against testserver; conformance case added.
- [ ] **Step 2–4:** FAIL → implement in helper using `runtime::ImageManager` (helper already links runtime) → PASS (`cargo test -p nanosb-protocol -p nanosb-client -p nanosb-cli`, `cargo build -p nanosb-conformance`).
- [ ] **Step 5:** Images view; banner when capability absent (sketch screen 5).
- [ ] **Step 6:** Docs: protocol.md, runtime-capability-contract.md capability table, SDK READMEs if SDKs expose it (or note "not yet in SDKs"). Cloud/shim impact statement in PR: additive, helper-only.
- [ ] **Step 7:** Commit `feat(protocol): add images capability` then `feat(desktop): images view`.

### Task 12 (DSK-12): Packaging, signing, release, docs, E2E

**Files:** `desktop/src-tauri/tauri.conf.json` (bundle, sidecars `nanosb-runtime`, `gvproxy`; resources `libkrunfw*.dylib`, `guest-bin/exec-agent`, `entitlements.plist`), `.github/workflows/release.yml` (desktop job), `.github/workflows/ci.yml` (desktop build/test job), `scripts/desktop/bundle-sidecars.sh`, `desktop/tests/e2e/*.rs` (opt-in WebDriver), README, AGENTS.md (layout + commands), `docs/desktop.md`, web docs `content/docs/desktop/*.md` + `_meta.json`.

- [ ] **Step 1:** CI job: `cargo test -p nanosb-desktop`, `npm --prefix desktop ci && npm --prefix desktop test`, `cargo tree` FFI guard (Global Constraints), size check of release binary ≤ 15 MB (now ≤ 25 MB, `docs/desktop.md`).
- [ ] **Step 2:** Bundle script reuses the runtime bundle layout (`bin/nanosb-runtime`, `bin/gvproxy`, `libs/libkrunfw*.dylib`, `guest-bin/exec-agent`, `entitlements.plist`); dev builds ad-hoc sign with `com.apple.security.hypervisor`. Release signs with Developer ID + notarizes (requires secrets `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_ID`, `APPLE_TEAM_ID`, `APPLE_APP_PASSWORD` — prerequisite, ask maintainer).
- [ ] **Step 3:** E2E (opt-in, `--ignored`, like `tui::vm_test`): launch app → New agent (shell image) → type `echo hi` → see `hi` → quit → relaunch → pane reattached → kill → sandbox gone.
- [ ] **Step 4:** Verify budgets (installer ≤ 40 MB, RSS ≤ 150 MB with 4 panes, cold start ≤ 400 ms); record in `docs/desktop.md`.
- [ ] **Step 5:** Docs (repo + web), mark old branch's `desktop/DESIGN.md` superseded (note in `docs/desktop.md`).
- [ ] **Step 6:** Commit `ci(desktop): build, sign and release desktop app` and `docs: desktop app`.

---

## Dependencies

```
DSK-0 ─► DSK-1 ─► DSK-2 ─┬─► DSK-9
DSK-3 ───────────────────┤
DSK-4 ─► DSK-5 ─► DSK-10 │
DSK-4 ─► DSK-6 ─► DSK-7 ─┴─► DSK-8
DSK-4 ─► DSK-11 (protocol part can start any time)
all ─► DSK-12
```

Parallelizable from day one: DSK-0/1/2 (host), DSK-3 (commands), DSK-4 (scaffold).

## Issue map

Epic: [nanosandboxai/nanosandbox#274](https://github.com/nanosandboxai/nanosandbox/issues/274)

| Task | Issue |
|---|---|
| DSK-0 Spike: FFI-free create path | [#275](https://github.com/nanosandboxai/nanosandbox/issues/275) |
| DSK-1 `sandbox` `vm` feature | [#276](https://github.com/nanosandboxai/nanosandbox/issues/276) |
| DSK-2 Shared create path in `nanosb-host` | [#277](https://github.com/nanosandboxai/nanosandbox/issues/277) |
| DSK-3 `nanosb-commands` | [#278](https://github.com/nanosandboxai/nanosandbox/issues/278) |
| DSK-4 Scaffold + runtime manager | [#279](https://github.com/nanosandboxai/nanosandbox/issues/279) |
| DSK-5 Sandboxes view | [#280](https://github.com/nanosandboxai/nanosandbox/issues/280) |
| DSK-6 PTY bridge + terminal | [#281](https://github.com/nanosandboxai/nanosandbox/issues/281) |
| DSK-7 Workspace grid + kill/teardown | [#282](https://github.com/nanosandboxai/nanosandbox/issues/282) |
| DSK-8 Persist + reattach | [#283](https://github.com/nanosandboxai/nanosandbox/issues/283) |
| DSK-9 New agent + palette | [#284](https://github.com/nanosandboxai/nanosandbox/issues/284) |
| DSK-10 Drawer + Volumes | [#285](https://github.com/nanosandboxai/nanosandbox/issues/285) |
| DSK-11 `images` capability + view | [#286](https://github.com/nanosandboxai/nanosandbox/issues/286) |
| DSK-12 Packaging, release, docs, E2E | [#287](https://github.com/nanosandboxai/nanosandbox/issues/287) |
