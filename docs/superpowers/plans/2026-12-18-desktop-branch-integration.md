# Desktop Branch Integration Plan

> **Status:** done. The Windows branch, `origin/main` and `claude/awesome-jennings-6dbfbc` (with `install-phase0`) are merged into the desktop branch (`197b7e8a`, `53ec7bb1`, and later merges); what is left is the one pull request for 0.4.0.

**Goal:** Bring the release, auto-update and Windows work into the desktop branch `claude/desktop-ui-tauri-design-8b02b8`, keeping every feature working and every check green.

## What is out there (as of 2026-12-18)

| Branch | Head | What it holds | Relation to our branch (`9c776136`) |
|---|---|---|---|
| `claude/sleepy-kepler-8de90d` | `0eaac4b7` | **Windows support**: platform APIs, host/runtime fixes, desktop core and title bar, CI/release jobs, docs. Also a merge of `origin/main` `f7602787` (Windows platform seam, #359). | Built **on top of ours**: 9 commits ahead, 0 behind. A fast-forward. |
| `claude/install-phase0` | `1651b680` | **Release, Phase 0**: separate CLI and desktop installs, the startup screen, the desktop installer, size limits. | Forked from `166ff556`; 3 commits ahead, 5 behind (our 5). |
| `claude/awesome-jennings-6dbfbc` (PR #387, targets `install-phase0`) | `86aee95d` | **Auto-update and Phase 0 follow-ups**: in-app updater, update UI (sketch 7d/7e), helper swap after an update, signed update bundles and manifest, macOS self-signed signing, 0.4.0 release notes. TUI pre-launch checks shared with `nanosb doctor`. Drops the duplicate `exec-agent` CI job. | **Contains `install-phase0`.** Forked from `166ff556`; 18 commits ahead, 5 behind. 135 files, +11k / −2.5k. |
| `origin/main` | `5bdf21b2` | #386 (a platform test fix) on top of #359. | Already merged into sleepy-kepler except `5bdf21b2`; merging it there is **conflict-free**. |
| Our working tree | (uncommitted) | Two reviewed fixes: Open terminal on starting rows, and the bare `$` pane. | 36 files, not committed yet. |
| PR #384 `claude/great-jemison-13412b` → main | | Remote MCP servers and `${VAR}` in sandbox MCP config. | **Not part of this request.** Listed because it touches the same MCP config generation. |

`awesome-jennings` contains `install-phase0`, so merging `awesome-jennings` brings in both release branches at once.

## Dry-run results (`git merge-tree`, nothing written)

- **sleepy-kepler + origin/main:** no conflicts.
- **sleepy-kepler + awesome-jennings:** **32 files conflict.**
  - **Desktop runtime lifecycle** (the hardest part): `runtime_mgr.rs`, `runtime_sup.rs`, `bundled.rs`, `preflight.rs`, `helper_stop.rs`, plus their `_tests.rs`, `lib.rs`, `watchers.rs`, `settings_store_tests.rs`. Windows changed how the helper is found, spawned and stopped. Phase 0 and the updater changed where the runtime is installed (`desktop/runtime/<version>/`), the startup screen and the helper swap after an update. Both sides edited the same functions.
  - **Runtime and CLI:** `runtime/crates/runtime/src/{firmware.rs,runtime/libkrun.rs}`, `crates/host/src/deploy.rs`, `src/main.rs`, `src/bin/nanosb_runtime.rs`, `src/tui/{run.rs,tests.rs}`. The causes are Windows paths on one side, and `doctor` / shared pre-launch checks and install paths on the other.
  - **CI and release:** `.github/workflows/{ci.yml,release.yml}`. One side added the Windows jobs, the other added updater signing, the update manifest, macOS self-signed signing, size limits and dropped the duplicate `exec-agent` job.
  - **UI and tests:** `nsb-shell.ts`, `ui/gallery.ts`, `ui-kit.html`, `e2e/support/ipc-stub.ts`.
  - **Docs:** `AGENTS.md`, `README.md`, `docs/desktop.md`, `docs/release-verification.md`, web-docs-pending `building.md` / `index.md`, the parity README.
- **Our uncommitted fixes against sleepy-kepler** overlap in 11 files: `commands/{start,workspace}.rs`, `new_agent.rs`, `crates/host/tests/agent_spawn.rs`, the VM test files, sketch, parity README and docs. **Against awesome-jennings** they overlap in 5 files, all docs, sketch or stub.

## Order

1. **Commit our two fixes** on `claude/desktop-ui-tauri-design-8b02b8`: `feat(desktop): Open terminal while a sandbox starts` and `fix(desktop): open the agent, not a shell, when the pane command is missing`. This needs your OK.
2. **Fast-forward to Windows:** reset the branch onto `claude/sleepy-kepler-8de90d` (a pure fast-forward of `9c776136`), then rebase the two fix commits on top. That means resolving the 11 overlapping files, keeping the Windows changes and the fixes together. Build and run the desktop tests.
3. **Merge `origin/main`** (`5bdf21b2`). There are no conflicts.
4. **Merge `claude/awesome-jennings-6dbfbc`** (release + auto-update) in one merge commit, resolving the 32 files by area. Each area is resolved and tested before the next. Both sides are always combined, never one dropped (AGENTS.md, mandatory).
   1. **Runtime lifecycle.** Phase 0's versioned install dir and the updater's helper swap must work on Windows too: the Windows helper spawn/stop and the named pipe instead of a socket. Tests: the desktop core suite, plus the runtime_mgr / runtime_sup / bundled / preflight tests from both branches.
   2. **Runtime + CLI + TUI.** Combine the Windows paths with `doctor` / the shared pre-launch checks. Tests: `cargo test -p nanosb-cli` (TUI suite), `-p runtime --lib`, `-p nanosb-host`, `-p nanosb-platform`.
   3. **CI and release workflows.** Combine into one set of jobs: Windows jobs, the updater signing and manifest, the macOS signing, the 25 MB limits, one `exec-agent` job. The Windows installer must also produce a signed update bundle, or that gap is named explicitly as open.
   4. **UI, stubs, gallery and sketches.** Keep the update screens (7d/7e) and the Windows title bar; re-capture the parity pairs whose look changed.
   5. **Docs**, including AGENTS.md's source-of-truth rows for both features, and the 0.4.0 release notes, now naming Windows.
5. **Full check on the Mac:**
   - `cargo test` for cli, desktop, host, platform, runtime, sandbox and mcp-broker;
   - clippy and fmt;
   - `check-no-ffi`;
   - Vitest for desktop and ui, plus the ui size gate;
   - the desktop build;
   - the full Playwright suite (chromium + webkit);
   - a bundled app build you can try: the startup screen and updater on top of the new drawer, MCP sign-in and Connect rows.
6. **Windows check on the VM.** The Windows session has the VM and its scripts. It re-runs its 9 Windows commands and the install / update / uninstall run on the merged branch.
7. **Push and CI.** Push the integrated branch and open a PR to `main`, after you say so. That is the first run of the Windows CI and release jobs, the Linux size limit and the single `exec-agent` job.
8. **Tidy up.** PR #387 (`awesome-jennings` → `install-phase0`) is then superseded: close it with a note pointing to the integration PR, once you agree. The other branches stay as they are until the integration PR is merged.

## How the work is split

- **This session** does steps 1–5 in this worktree. Each conflict area goes to its own implementer, with a review after each area, as in the earlier plans.
- **The Windows session** (`claude/sleepy-kepler-8de90d`) only runs step 6 on the VM, and only after step 5 passes. It makes no new commits on the shared branches meanwhile.
- The update and release session (PR #387) is done. Its author notes, the open updater signing key secrets and the docs-site push, are carried into the integration PR's checklist.

## Before starting

- **Disk:** a full Rust + Playwright run needs about 8 GB. Free space is about 5 GB, and the build folders of the other worktrees have to be cleaned first.
- **Freeze:** no new commits on `sleepy-kepler` or `awesome-jennings` while this runs. If one lands, it is merged again in the same way.

## Open decisions for you

1. Commit our two fixes first (step 1)?
2. Include PR #384 (remote MCP in sandbox config) in this integration, or leave it for `main`?
3. When step 5 passes: push and open the integration PR (step 7)?
