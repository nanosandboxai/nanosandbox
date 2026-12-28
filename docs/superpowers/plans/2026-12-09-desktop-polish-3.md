# Desktop polish 3 — plan of changes (2026-12-09)

> **Status:** implemented on the desktop branch (`claude/desktop-ui-tauri-design-8b02b8`) for 0.4.0.

Source: user feedback with four screenshots (New sandbox Model dropdown,
the Workspace's right panel, a raw `invalid_state: host disk too full…`
error strip, Settings → Provider keys → Environment card).

Sketches for the choices: `desktop/design/sketches/panel-variants.html`
(sandbox panel A/B/C, each with the new splitter) and
`desktop/design/sketches/toast-variants.html` (notification placement A/B/C).

## What I found

| Area | Finding |
|---|---|
| Splitter | The Workspace grid is `1fr 240px` (`nsb-workspace.styles.ts`); the right panel can't be resized. |
| Form controls | The New sandbox sheet still uses native `<input list>` + `<datalist>` (Model, Project) and native `<select>` / number inputs (11 native controls in `nsb-new-agent.ts`). The datalist popup is the browser's: narrow, cut-off names ("claude-"), no theme. Native inputs also remain in `nsb-import-sheet`, `nsb-secrets`, `nsb-drawer-env`, `nsb-sandboxes`, `nsb-palette`, `nsb-project-menu`. The kit has no combobox (free text + suggestions). |
| Errors | 25 components draw their own inline `.notice` / `role="alert"` strips and `.note` "saved" lines; raw protocol codes leak through (`invalid_state: …`). |
| Toasts | Two components (`nsb-volumes`, `nsb-pane`) render their own `nsb-toast` in place; the bell (`nsb-notifications`) is a separate list. |
| Panel | 240 px column: facts, changed files, View diff / Upload / Env buttons, MCP. Env shows only the runtime *secret* store of a running sandbox. |
| Env vars | New sandbox has `env_file` and `use_env` (pass named host keys). Settings → Provider keys → Environment only imports provider keys from the login shell. No app-wide variables, no per-sandbox key=value. |

## Phase 1 — Resizable panel (splitter)

- 8 px vertical splitter between the terminal area and the right panel
  (Tabs and Grid layouts): drag to resize 260–560 px (default 340), cursor
  `col-resize`, keyboard: focusable, ←/→ 16 px, Home/End min/max; double-click
  resets; width persisted in `workspace.json` (`drawer_width`, optional,
  additive). xterm panes refit on drag end (throttled during drag).
- New kit control `nsb-splitter` (also usable for future split views).
- Tests: Vitest (keyboard, clamp, reset), e2e (drag changes width, terminal
  refits, width survives reload).

## Phase 2 — Every control from the kit

- New kit `nsb-combobox` (free text + filtered suggestion list, top-layer
  popover like `nsb-select`, full-width options with ellipsis + tooltip,
  keyboard, form-associated). Used for Model, Project, Add key name.
- Migrate every native control to kit components: New sandbox sheet,
  Import sheet, Secrets, drawer Env, Sandboxes filter, palette input,
  project menu filter. Guard test: no raw `<input>`, `<select>`,
  `<textarea>`, `<datalist>` in `desktop/src/components` (allowlist only the
  terminal/xterm and the palette's own field if it must stay raw).
- Kit size: combobox + splitter don't fit the 26 KB gate (≈120 B left).
  **Decision K1:** raise the gate to 28 KB gz.

## Phase 3 — Sandbox panel redesign (choose A, B or C)

- Implement the chosen variant from `panel-variants.html` with the kit:
  header (status, name, agent/model chip, branch, Restart / Stop / More
  icon actions), resource meters from `metrics`, changed files with
  +/− counts, Env section (Phase 5), MCP, Snapshots, Upload, Open shell.
- The splitter (Phase 1) gives it room; layout adapts from 260 to 560 px.
- Parity: new `panel-sketch.png` / `panel-app.png`.

## Phase 4 — One place for notifications (choose A, B or C)

- One app-level toaster (in `nsb-shell`) fed by a single `notify({tone,
  title, detail?, action?})` API; every page uses it. Success/info
  auto-hide (4 s), warnings/errors stay until dismissed, max 3 visible.
  Every notification is also added to the bell's history.
- Remove page-local toasts and inline "saved"/error strips that are really
  notifications; keep inline messages only for form validation next to
  the field and for page states (empty / offline banners).
- Human messages for runtime errors: map protocol codes to plain text
  (e.g. `invalid_state: host disk too full (785 MiB free, need at least
  2048 MiB)` → "Not enough disk space to start a sandbox: 785 MB free,
  2 GB needed." with an "Open storage" action). The code stays in the
  bell's details.
- Guard test: no `nsb-toast` outside the shell's toaster.

## Phase 5 — Environment variables

1. **App-wide variables** (Settings → new section **Environment**, SANDBOXES
   group; the login-shell import card moves there too):
   - Table Name / Value / Secret / actions; **Add variable** dialog;
     **Import .env file** (parse `KEY=VALUE`, comments, quotes; preview with
     conflicts before saving); Edit / Delete.
   - Values: non-secret values in `settings.json`; values marked *Secret*
     go to the OS keychain (like provider keys) and never cross IPC back.
   - Passed to every new sandbox. Resolution order (documented):
     app-wide variables → provider keys (existing order) → per-sandbox
     variables (last wins). Reserved names refused (PATH, HOME, NANOSB_*…).
2. **Per sandbox, at creation** (New sandbox sheet → "Environment"
   section): key/value rows (with Secret toggle) and/or an env file;
   the inherited app-wide ones listed read-only.
3. **Per sandbox, in the panel** (Env section of the chosen panel): view
   inherited + own variables; add / edit / remove own ones. A running
   sandbox gets them on its next restart ("Restart now" action); the
   runtime secret store stays as today for live secrets.
   Storage: the sandbox's own variables are kept by the desktop per
   sandbox (`$NANOSB_HOME/desktop/sandbox-env/<name>.json`, names + non-
   secret values; secrets in the keychain under the sandbox name) and
   applied at (re)start.
- Tests: env-file parser, precedence, reserved names, secrets never in
  DTOs/files, restart applies changes; e2e for each flow.

## Order

1. Phase 2 (combobox + migration) and Phase 1 (splitter): base controls.
2. Phase 4 (notifications): every later phase reports through it.
3. Phase 5 (env vars) then Phase 3 (panel), which hosts the per-sandbox Env.

## Decisions needed

- **P1 — sandbox panel:** A tabbed inspector, B collapsible sections, or
  C summary + actions bar. I recommend **B**: closest to today, everything
  one scroll away, and the Env section fits naturally.
- **N1 — notifications:** A bottom-right stack, B top-centre pill, or C
  status bar + bell. I recommend **A** (+ every toast kept in the bell).
- **K1 — kit size gate:** raise 26 → 28 KB gz for `nsb-combobox` and
  `nsb-splitter` (recommended), or keep 26 KB and make the combobox
  app-local.
- **E1 — secret env values:** store secret values in the OS keychain
  (recommended), or keep all values in `settings.json` (simpler, but
  readable on disk).

## Decisions (user, 2026-12-09)

- **P1:** C — summary card + actions bar ("include Summary + action bar").
- **N1, K1, E1:** as recommended — bottom-right stack (+ bell history),
  kit gate 28 KB gz, secret env values in the OS keychain.
