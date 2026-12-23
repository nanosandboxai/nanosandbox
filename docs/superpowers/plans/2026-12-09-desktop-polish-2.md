# Desktop polish 2 — plan of changes (2026-12-09)

> **Status:** implemented on the desktop branch (`claude/desktop-ui-tauri-design-8b02b8`) for 0.4.0.

Source: user feedback with five screenshots (Settings → Sandboxes resources,
Provider keys table, Volumes page, a drawer header's ⟳ ✕, the pane's start-up
steps). Every UI change is sketched first in `desktop/design/sketches/`,
built with the `@nanosandbox/ui` kit, and re-captured in
`desktop/design/parity/`.

## What I found

| Area | Finding |
|---|---|
| Widths | Each kit control has its own width (`nsb-text-field` 220 px, `nsb-select` 200 px, Settings overrides some), so a row of number fields and the select below them have different widths and left edges. The number fields also cram the placeholder and the unit together ("agent default vCPU"). |
| Provider keys | The table lists every key any agent accepts: 60 names, of which 40 come from `crush` and 36 from `oh-my-openagent` (AIHUBMIX, ALIBABA_SINGAPORE, BAKERYHUB…). Only 25 keys are used by two or more agents. Remove exists only for Keychain rows; there is no way to add a key the catalog doesn't know. The action column has no fixed width, so "Set…" and "Replace… Remove" don't line up. (Replace… is now **Edit**, user 2026-12-09.) |
| Shortcuts | `desktop/src/keymap.ts` hard-codes every binding in `appKey()`; Settings shows a read-only table. ⌘M and ⌃⌘F belong to the macOS app menu (`lib.rs`). |
| Volumes | **Root cause of the odd behaviour:** the runtime helper (`src/bin/nanosb_runtime.rs`) forwards every volume verb to a *running sandbox's* supervisor, and the desktop picks the first running sandbox (`commands/volumes.rs::via_sandbox`). With nothing running you can't list or create volumes, yet the registry is just a host folder (`$NANOSB_HOME/volumes`, `VolumeRegistry` in `src/supervisor/volumes.rs`). Then the page compounds it: the "start a sandbox" state is shown as a red error; the header says "0 · 0 MB" although nothing was read; "No volumes yet." is hidden whenever there's an error; the inline create form stays open after a failure; the list never refreshes when sandboxes start or stop; removing a volume a running sandbox mounts is not blocked. |
| Images | "Pull…" toggles an inline form above the table, like Volumes. |
| Icons | 35 places draw icons as text glyphs (⟳ ↻ ✕ ＋ ▾ ⌕ ◇) at the body font size, so they render 9–11 px — the tiny ⟳ ✕ in the screenshot. |
| "…" labels | Buttons and menu items end in "…": Pull…, Set…, Save to Keychain…, Clean up…, Kill…, New sandbox…, Import sandbox.yml…, Open folder…. |
| Start-up progress | The pane shows only 4 coarse steps from `nanosb_host::agent::CreateStep` (Cloning / Planning / Booting / WaitingExec, labelled "Preparing sandbox", "Booting microVM", "Attaching terminal"). "Booting microVM" covers everything the supervisor does (image resolve/pull, rootfs, network, VM start, guest init) with no detail, timing or log. The spinner is a ~6 px dot. |

## Phase A — Rules first (agent skill + docs)

Added to `.claude/skills/nanosandbox-desktop-ui/SKILL.md` and `docs/desktop-ui.md`:

1. **One control width.** Inside an `nsb-row` every input-type control (text,
   number, select, slider, segmented) is the same width,
   `--nsb-control-width` (280 px; full width below the row's wrap point).
   Switches and checkboxes sit at the right end; buttons align right.
   Applies in Settings, sheets and dialogs across the app.
2. **Icons are SVG, never text glyphs.** Use the shared icon set: 16 px
   inside a 28 px hit target (min 24 px), 18 px in the rail. No ⟳ ✕ ＋ ▾ etc.
   as characters.
3. **No "…" on actions.** Buttons and menu items never end in "…" (say what
   happens: "Pull image", "Set key", "Clean up"). "…" is allowed only in
   placeholders and in-progress text ("Loading…").
4. **Create and edit flows open a dialog or sheet**, never a form that
   appears inline above a list.

Each rule gets a test guard: a Vitest scan of `desktop/src/components` for
glyph icons and for action labels ending in "…" (fails on new ones).

## Phase B — Aligned widths (kit + every form)

- Kit: token `--nsb-control-width` in `ui/src/tokens.css`; `nsb-row` sizes
  slotted input controls to it; `nsb-text-field`, `nsb-select`,
  `nsb-slider`, `nsb-segmented` default to it (segments share the width).
- Number fields: placeholder "Agent default" / "No timeout", unit as a
  separate muted suffix with its own spacing; steppers inside the same width.
- Apply in all Settings sections, the New sandbox sheet, the Import sheet and
  the new dialogs (Phases D, E, F). Remove per-screen width overrides.
- Tests: kit test that all row controls report the same width; e2e check
  that the controls' left and right edges match within each Settings card.
  Re-capture `settings-*-app.png`, `new-app.png`, `import-app.png`.

## Phase C — Provider keys

1. **Shorter list.** Show by default only the common keys: ANTHROPIC,
   OPENAI, OPENROUTER, GEMINI, GOOGLE_API_KEY, AWS access key + secret,
   AZURE_OPENAI, GROQ, DEEPSEEK, XAI, MISTRAL, plus every key that is the
   only way into an agent we ship (CLAUDE_CODE_OAUTH_TOKEN, CODEX_API_KEY,
   CURSOR_API_KEY, …). The list lives in `desktop/src-tauri/src/keys.rs`
   (`COMMON_KEYS`), checked against the catalog at test time. Any other key
   appears only when it has a value (env, login shell, Keychain) or the
   user added it. BAKERYHUB_API_KEY and the rest of the long tail disappear.
2. **Add key** button → dialog: key name with suggestions from the whole
   catalog (60 names), or a custom name (`^[A-Z_][A-Z0-9_]*$`; reserved
   names like PATH, HOME, NANOSB_* refused); value (password field, cleared
   after save); "Pass to" = the agents that accept it (catalog key) or
   chosen agents / all agents (custom key). Names + agent list are stored in
   `settings.json`; the value only in the Keychain. Sandbox creation
   (`new_agent::agent_env`) passes custom keys to the chosen agents through
   the same resolver; values never cross IPC.
3. **Delete.** Every row with a Keychain value has Remove (confirm dialog).
   Added rows also have Delete (removes the value and the row). Rows coming
   from the environment or the login shell show why they can't be deleted
   here (tooltip: unset it in your shell).
4. **Alignment.** Fixed column widths; Source chip column fixed; actions
   column right-aligned with fixed-width buttons from the kit; labels "Set
   key", "Edit" (enter a new value; the stored one is never shown),
   "Remove", "Save to Keychain". There is no Replace option.
- Tests: Rust — common list ⊂ catalog, custom key validation, custom key
  reaches the agent env, values absent from every DTO (serde), in-memory
  keyring only. Vitest — filtering, add/delete flows. e2e + parity re-capture.

## Phase D — Custom keyboard shortcuts

- `keymap.ts` becomes data-driven: a table of actions with default bindings
  per platform; `appKey()` matches against the effective table
  (defaults + user overrides).
- `settings.json` gets `shortcuts: { <action>: "<binding>" | null }`
  (null = unbound), versioned and tolerant like the rest.
- New Settings section **Keyboard shortcuts** (moved out of Terminal &
  appearance): each action with its binding; click → record the next key
  combination (new kit control `nsb-shortcut-field`), Esc cancels,
  Backspace clears. Conflicts are shown inline and must be resolved before
  saving; "Reset" per row and "Reset all".
- Not rebindable (shown, locked, with the reason): ⌘Q, macOS menu-owned ⌘M
  and ⌃⌘F, and keys a terminal needs (Ctrl+C/D/Z, plain letters, Tab).
- Tests: matcher with overrides, conflict detection, reserved keys, settings
  round-trip, e2e record-and-use a new binding.

## Phase E — Volumes, fixed step by step

1. **Runtime helper serves volumes itself.** In `src/bin/nanosb_runtime.rs`,
   `VolumeCreate/List/Get/Remove` without a sandbox name are answered from
   the host `VolumeRegistry` (same `$NANOSB_HOME/volumes`); with a name they
   proxy as today. Additive: nothing that works today changes; the
   cloud node agent and the shim use `nanosb supervise`, not the helper, so
   they are unaffected. Covered by a helper test, the conformance harness,
   and a local `nanosb-runtime` run; `docs/protocol/protocol.md` notes the
   no-name form.
2. **Desktop backend** (`commands/volumes.rs`): call the helper without a
   sandbox; drop `via_sandbox` / `NEEDS_RUNNING`. Remove is refused with a
   clear message while a running sandbox mounts the volume.
3. **Page states**: loading skeleton → empty state ("No volumes yet" +
   Create volume) → table. Real errors use an `nsb-banner` with Retry; the
   header count shows only once the list is read.
4. **Create volume dialog** (`nsb-dialog`): name (validated as you type,
   duplicate names caught), backing: "Managed by nanosandbox" or "Existing
   folder" (folder picker); quota shown disabled with "not supported in this
   build". Create runs in the dialog; errors stay in the dialog.
5. **Rows**: Browse and Remove as SVG icon buttons with tooltips; "Mounted
   in" refreshes when sandboxes start/stop (existing sandbox events).
- Tests: Rust (helper verbs without a sandbox, mounted-volume remove
  refusal), Vitest (each state), e2e (create via dialog, remove confirm),
  parity `vol-app.png`.

## Phase F — Images: Pull image dialog

- "Pull image" button → dialog: image reference (with format hint and
  validation) → Pull. Progress (layers, bytes) shows in the dialog; it can
  be closed while the pull continues, which then shows in the row and a
  notice when done. Row actions "Pull again" / "Remove" as SVG icon buttons.
- Tests: Vitest + e2e + parity `img-app.png`.

## Phase G — Icons and "…" labels everywhere

- Replace all 35 glyph icons with the SVG icon set via `nsb-icon-button`
  (drawer headers, Images, Secrets, Sandboxes rows, ws drawer refresh,
  pane header, etc.).
- Rename every "…" action: Set key, Save to Keychain, Clean up,
  Kill, Pull image, New sandbox (menu item), Import sandbox.yml, Open folder.
- Toolbar: New sandbox is an icon-only coral ＋ (tooltip and accessible
  name "New sandbox ⌘N") with its ▾ menu (done 2026-12-09).
- Guard tests from Phase A go green; re-capture every affected parity pair.

## Phase H — Detailed microVM start-up progress

1. **Finer host steps** in `nanosb_host::agent` (`CreateStep` gains
   sub-steps with detail text): clone project · plan deploy · resolve image
   (cached / pulling with bytes) · prepare root filesystem · apply mounts and
   credentials · spawn supervisor · start network (gvproxy) · boot VM ·
   guest init · exec channel ready · attach terminal. Shared with the TUI
   (it gets the same labels).
2. **Supervisor phases**: the supervisor records its current phase in the
   sandbox's `state.json` (new optional `boot_phase` field, additive; older
   readers ignore it). The desktop polls it during Booting.
3. **Pane UI**: a step list with a real spinner (16 px), each step's elapsed
   time, a detail line ("Pulling ghcr.io/… 45 / 120 MB"), and "Show log"
   which expands the last lines of the sandbox's boot log. On failure the
   failing step is marked and the log stays open.
- Tests: host step order (unit), `state.json` round-trip with and without
  `boot_phase`, Vitest pane rendering, the desktop VM e2e test asserts the
  steps appear in order. Runtime rule: exercised through `nanosb run` /
  `nanosb supervise` locally; cloud/shim impact stated (additive field only).

## Order

1. A (rules + guards) → B (widths) → G (icons + labels): the visual base.
2. C (provider keys) → D (shortcuts).
3. E (volumes, runtime helper first) → F (images).
4. H (start-up progress, needs the runtime change).

Each phase is its own commit series with docs (`docs/desktop.md`,
`docs/web-docs-pending/desktop/`) and parity screenshots updated in the
same change.

## Decisions needed

- **E1 — volumes without a running sandbox:** change the runtime helper to
  serve volume verbs itself (recommended, additive), or have the desktop read
  `$NANOSB_HOME/volumes` directly (desktop-only, but duplicates the
  registry's rules).
- **C1 — common keys:** the list in Phase C.1, or a different set.
- **H1 — progress depth:** host sub-steps + supervisor `boot_phase`
  (recommended, touches the runtime), or host sub-steps + boot-log tail only
  (desktop/host only, less precise inside "Boot VM").
