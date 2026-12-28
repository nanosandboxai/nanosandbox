# Sandbox Drawer Redesign Implementation Plan

> **Status:** implemented on the desktop branch (`claude/desktop-ui-tauri-design-8b02b8`) for 0.4.0.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build the redesigned Sandboxes detail drawer that the user approved in sketches 2c, 2c′, 2c″ and 2c‴.

**Architecture:**
- **Kit (`ui/`):** two kit additions come first: a sparkline, and a dot on tabs.
- **Rust core:** gives the drawer last-run facts, recent logs for a stopped sandbox, and a saved Sandboxes drawer width.
- **UI:** `nsb-sandbox-drawer.ts` is then rebuilt to the sketch.

**Tech Stack:** Lit + `@nanosandbox/ui`, Tauri 2 (Rust, ts-rs), Vitest, Playwright.

**Spec:** the data-notes of `desktop/design/sketches/index.html` screens `#sb-dr-stop` (2c), `#sb-dr-run` (2c′), `#sb-dr-menu` (2c″) and `#sb-dr-states` (2c‴). They are binding.

The user's changes after the first round of sketches:
- The name, the primary button, the state's icon buttons, ••• and × sit on one line.
- The status line is the only line under the name.
- There is no agent · project subtitle.

## Global Constraints

- Sketch first; the sketch is already done. After a UI change, re-capture the affected parity pairs and keep `desktop/design/parity/README.md` current.
- Use the kit: a missing control goes into `ui/`, with a gallery entry and the 32 KB gz gate green.
- Notifications go through `notify()`/`notifyError()` only, never an inline red strip. Action labels have no "…". Icons come from `icons.ts`.
- Tests never write into the real `$HOME`. Run cargo with `HOME=$(mktemp -d) CARGO_HOME=~/.cargo RUSTUP_HOME=~/.rustup CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0`.
- Docs move in the same change: `docs/desktop.md` (Sandboxes drawer), `docs/web-docs-pending/desktop/usage.md`, and the AGENTS.md rows.
- Nothing is committed, and nobody stops or starts the user's running app.

## Review Focus

1. A long sandbox name at the 420 px minimum width truncates with "…" and never wraps or moves the buttons.
2. A stopped sandbox whose supervisor is gone still shows its final log lines, read from the log file. When the file can't be read, a muted line with **Try again** appears, never a red banner.
3. The primary button always matches the live state as it changes: Start → Starting → Open terminal, with no stale button left behind.
4. Remove keeps the existing safe flow (stop → wait → save project work → remove) and its confirm.
5. The width dragged by the user survives an app restart and is clamped to its minimum and maximum.

---

### Task D1: Kit — `nsb-sparkline` and tab dot

**Files:**
- `ui/src/sparkline.ts` (new)
- `ui/src/tabs.ts` (add `dot` and `dotLabel` to TabItem)
- `ui/gallery.ts`
- `ui/README.md`
- `ui/tests/{sparkline,tabs}.test.ts`
- `desktop/design/sketches/ui-kit.html`: add both controls if they aren't there.

**Interfaces:**
- **`<nsb-sparkline>`:**
  - `.values: number[]`; `max?: number` (default: the largest value); `label: string`, used as the accessible name. It has `role="img"`.
  - It draws an SVG polyline with a soft fill, using kit tokens and the colour from the sketch.
  - Empty data draws a flat baseline.
  - It never animates on an update.
- **TabItem:**
  - `dot?: boolean` adds a small accent dot after the count.
  - `dotLabel?: string` is the dot's tooltip, and is appended to the tab's accessible name.

**Tests:**
- `sparkline_draws_points_scaled_to_max`
- `sparkline_empty_is_a_baseline`
- `sparkline_has_an_accessible_name`
- `tab_dot_renders_with_its_label`

### Task D2: Core — last run, recent logs when stopped, drawer width

**Files:**
- The DTO/command that feeds the drawer (find where `SandboxRow` and the drawer's data come from: `dto.rs` and `commands/sandboxes.rs`).
- `commands/logs.rs` (`logs_recent`, `boot_log_tail`).
- `persist.rs`. It already has a workspace `drawer_width` for the workspace panel. Add a separate `sandboxes_drawer_width`, or reuse the same field only if it's the same panel; check first.
- Tests beside each.

**Interfaces:**
- **Last-run facts for a stopped or exited sandbox:** started_ms, stopped_ms and exit_code, plus the failure reason from `state.json` `failure`. Add the missing ones to the drawer's DTO.
- **`logs_recent(name, lines=20)`:** when no supervisor answers, it falls back to the tail of the sandbox's log file (`boot_log_tail`). It returns `{lines, source: "live" | "file"}`. An unreadable file is an `ApiError` with a plain message; the UI shows it muted with Try again.
- **`sandboxes_drawer_width`:** get and set, clamped to 420 at the minimum and to the sketch's maximum (or a sane maximum if the sketch gives none), persisted in `workspace.json`.

**Tests:**
- `last_run_facts_for_a_stopped_sandbox`
- `recent_logs_fall_back_to_the_file_when_no_supervisor`
- `unreadable_log_file_is_a_plain_error`
- `sandboxes_drawer_width_is_clamped_and_persisted`

### Task D3: The drawer UI

**Files:**
- `desktop/src/components/nsb-sandbox-drawer.ts`; split it if it grows past one responsibility, e.g. `sandbox-drawer-header.ts` and `sandbox-drawer-overview.ts`.
- `desktop/src/components/icons.ts`: add `fork`, and `stop` if missing.
- `nsb-sandboxes.ts`, for the width splitter and the wiring.
- Tests: `desktop/tests/nsb-sandbox-drawer.test.ts`, the Playwright drawer spec, parity pairs `sb-*`, and docs.

**What to build:** exactly the four screens' data-notes:
- **Header line 1:** dot + name (truncates; full name as a tooltip), then right-aligned: the state's primary button, its icon buttons, •••, and ×.
- **Status line** under the name.
- **••• menu:** Snapshot, Fork, Recreate, Copy name, Reveal folder, a separator, Remove (danger).
- **Overview:**
  - Running: metric cards with sparklines; keep a short in-memory history from the metrics the page already polls.
  - Stopped: a **Last run** card.
  - Details list: Image, Project (path click-to-copy, branch, mount), Resources, Ports, and a folded Labels group.
  - Recent logs, with Open Logs tab under it.
  - No bottom action bar.
- **Tabs:**
  - Skills and MCP show their counts.
  - MCP gets a dot when a server needs Connect or Add token. Skills and MCP get one when changes aren't applied. Use the existing stores/events.
  - A tab the agent can't use is hidden.
- **Resizing and keys:**
  - The drawer resizes from its left edge with the kit `nsb-splitter`, and the width is saved via D2.
  - Esc closes the drawer; ⌘. opens •••.
  - The in-flight spinner on its buttons (just built) is kept.
- **Kill:** it is no longer in the drawer; the table row and the palette still have it.

**Tests (Vitest):**
- `header_primary_follows_state`, covering running, stopped, starting, error, paused.
- `long_name_truncates_and_buttons_keep_place`
- `stopped_shows_last_run_and_file_logs`
- `log_read_failure_is_muted_with_try_again`
- `menu_has_snapshot_fork_recreate_copy_reveal_remove`
- `remove_keeps_the_safe_flow_and_confirm`
- `mcp_tab_dot_when_a_server_needs_connect`
- `width_drag_is_saved`

**Tests (Playwright):** a drawer spec covering the same at 420 px, in Chromium and WebKit, plus a parity re-capture of the `sb-dr-*` pairs.
