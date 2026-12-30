---
name: nanosandbox-desktop-ui
description: Use for any UI work in Nanosandbox Desktop - files under desktop/src, ui/ (the @nanosandbox/ui kit) or desktop/design/ (sketches, parity). Covers screens, components, styling, Settings sections, forms, icons, tokens, motion, copy, the sketch-first workflow, and rebuilding the local Tauri app with a clean build to save disk space.
---

# Nanosandbox desktop UI rules

Human-readable version with the catalogue table: `docs/desktop-ui.md`. Kit API:
`ui/README.md` and the doc comment at the top of each `ui/src/<name>.ts`.

## 1. Sketch first

- **The look** (docs/desktop-ui.md, *The look*): tokens in
  `ui/src/tokens.css`, Space Grotesk + JetBrains Mono, floating panels, pill
  buttons, a title line per page.
- `desktop/design/sketches/index.html` says what each screen holds and does,
  `desktop/design/sketches/ui-kit.html` the same for the kit. They predate the
  look: for colours, type, shapes and placement the tokens and the app pictures
  in `desktop/design/parity/` win.
- Change the sketch first and get it approved, then change the app or kit.
- A UI change re-captures the affected pairs in `desktop/design/parity/` and
  keeps that README's "Remaining differences" list current.

## 2. Use the kit (`@nanosandbox/ui`)

- Import **per-component entries** in the app: `@nanosandbox/ui/button`,
  `@nanosandbox/ui/row`, and `@nanosandbox/ui/tokens.css` once at the root.
  Never import the index (`@nanosandbox/ui`): it registers every tag and the
  app still defines its own `nsb-split-button` tag; defining a tag twice
  throws.
- Settings is on the kit (the reference migration): its rows are `nsb-row`
  via `findRow()` in `desktop/src/components/settings-row.ts`, which only adds
  the *Find a setting* highlight.
- Every form control comes from the kit: no raw `<input>`, `<select>`,
  `<textarea>` or `<datalist>` in `desktop/src/components` (guarded by
  `desktop/tests/ui-rules.test.ts`; an exception needs a written reason in its
  allowlist). Free text with suggestions is `nsb-combobox`; restyle a bare
  field (palette, menu filter) through `::part(field)` / `::part(input)`.
  Do not hand-roll a control the kit already has.
- A control the kit lacks goes into the kit, not the app: draw it in
  `ui-kit.html`, add `ui/src/<name>.ts`, export it from `ui/src/index.ts` and
  `KIT_TAGS`, add the `exports` entry in `ui/package.json`, a `gallery.ts`
  entry, `ui/tests/<name>.test.ts`, and keep `npm --prefix ui run build` under
  the 32 KB gz size gate.
- Only Lit at runtime; Lit stays a peer dependency (one Lit in the app).

### Catalogue (one line each)

- `nsb-button` any action; one `filled` per view; `danger solid` only to confirm a destructive act; `text` for a list row's one plain action (Connect, Add token).
- `nsb-icon-button` glyph-only action; always give it a `label`, and a `tip` of one to three words when the label is longer.
- `nsb-text-field` free text, secrets, numbers with units, search, several lines (`multiline`); `kind` + a rule from `validation.ts` (section 6b).
- `nsb-select` one of a known list; never a native `<select>`.
- `nsb-combobox` free text with suggestions (model, project, key name), validated like the text field; never a native `<datalist>`.
- `nsb-switch` instant on/off (no Save button).
- `nsb-checkbox` choices in lists, tables, dialogs; mixed for "some".
- `nsb-segmented` 2-4 exclusive options side by side.
- `nsb-slider` bounded number where the range matters.
- Labels of buttons and menu items: one or two words, three at most, never a keyboard shortcut (tooltip instead).
- `nsb-shortcut-field` a keyboard shortcut as key caps; click records, Esc cancels, Backspace clears.
- `nsb-card` group of rows or a stat tile; `empty` for empty states; `heading` / `hint` slots for markup.
- `nsb-section` screen or Settings section heading with actions.
- `nsb-disclosure` a panel or drawer section that folds (chevron, count, dot for changes not applied; list button on its header line; `persist` remembers it).
- `nsb-divider` hairline between rows, groups, toolbar items.
- `nsb-splitter` drag handle that resizes the region next to it; the host lays out both sides.
- `nsb-row` every form or Settings line (see the row rule).
- `nsb-chip` short status or id labels; `source` for credential sources; `interactive` when it opens something (never a chip inside a `<button>`).
- `nsb-badge` count or "new" dot on a rail item or tab.
- `nsb-status-dot` sandbox state next to its name.
- `nsb-tooltip` names an icon button (label + shortcut); never interactive content.
  A list row's problem (an MCP server its agent skips, a name sandbox.yml
  uses) is a warning icon after its chips with the reason in a `wrap`
  tooltip: `rowWarning()` (`desktop/src/components/row-warning.ts`), never a
  cut-off reason line.
- `nsb-toast` something finished or failed, out of the way; in the app only through `notify()` (section 6a).
- `nsb-banner` a problem with the app itself, under the top strip.
- `nsb-progress` work under way; determinate when known.
- `nsb-step` one row of a step list (the startup screen); rows in a `role="list"`, a fix or command box slotted under it.
- `nsb-skeleton` first loads over 300 ms, shaped like the content.
- `nsb-dialog` short modal decision, above all a destructive confirm (`tone="danger"`); a view's destructive confirm uses `renderConfirmDialog` (`desktop/src/components/confirm-dialog.ts`), never a hand-rolled scrim.
- `nsb-menu` row actions and overflow lists anchored to a button.
- `nsb-sheet` forms and detail needing more room than a dialog (side or bottom); list buttons (*Add …*) in its `actions` slot, the form's buttons in `footer`.
- `nsb-tabs` views of one thing (Overview / Logs / Files).
- `nsb-nav-list` / `nsb-nav-item` places in the app: main rail (`variant="rail"`), Settings sidebar.
- `nsb-table` records with columns, selection and row actions.

## 3. The row rule (Settings and every form)

Label (and its help text under it) on the **left**; the control (select, field,
switch, segmented, slider, button) at the **right end** of the row. One
`nsb-row` per line. Help text goes under the label, **never under the control**.
The control is at most 65 % of the row width. Applies to every Settings section
and every future form.

**One control width.** Every input-type control in an `nsb-row` (text, number,
select, combobox, slider, segmented, shortcut) uses the same width, `--nsb-control-width: 280px`
(`ui/src/tokens.css`, both themes; full width under the label below the row's
480 px wrap point), so the controls of a card share one left and right edge.
Switches and checkboxes sit at the right end; buttons align right. Never set a
width on these controls in a screen (no per-section overrides); one input
control per row (split e.g. *Cursor* / *Cursor blink*). Number fields: the
placeholder says what blank means ("Agent default", "No timeout"), the unit
goes in the `suffix` slot. Hand-rolled form grids fill one field column.
Checked by `ui/tests/control-width.test.ts`, `desktop/e2e/kit-rows.spec.ts`
and `desktop/e2e/settings.spec.ts`.

**Create and edit open a dialog or sheet.** A create or edit flow opens an
`nsb-dialog` (short) or `nsb-sheet` (more room), never a form that appears
inline above a list.

**List buttons sit on the title's line.** A button that acts on a list or
table (*Add catalog*, *Add skills*, *New conversation*) goes on the same
line as the title above it, at the right end: in a sheet the kit's
`actions` slot (before Close), under tabs the kit tabs' `actions` slot
(the tabs' line), in a page the page head, in a panel or drawer section
its heading row. One line of help per empty list, not a note plus an
empty state. Never a button row under the list items,
where it moves as the list grows. A sheet's `footer` is only for the
buttons of the form it holds (Cancel / Save).

Right:

```html
<nsb-row label="Default agent" help="Used when a new sandbox does not name one.">
  <nsb-select .options=${agents} .value=${agent}></nsb-select>
</nsb-row>
```

Wrong (control inline under the label, help below the control, own layout):

```html
<div class="my-row">
  <label>Default agent</label>
  <nsb-select></nsb-select>
  <small>Used when a new sandbox does not name one.</small>
</div>
```

## 3a. Alignment (check it every time)

Every change is checked for alignment before it is done, in the app and in
the sketch, at a wide and a narrow width:

- **Same height on one line.** A control and the buttons beside it (a field
  and its *Add* / *Choose folder* / *Edit* button, a select and its action)
  share one height and one vertical centre: use the kit's sizes (`size="sm"`
  on both, or the default on both), never a button shorter or taller than
  the field next to it.
- **One left edge.** Labels, controls, group titles, table columns,
  checkboxes and help text of one section start on the same left edge; a
  nested group indents by the token step, never by an ad-hoc margin.
- **One right edge.** Controls and buttons in a section end on the same right
  edge (the row rule's right end); a lone button aligns right.
- **Baselines.** Text next to a control (a unit, a note, a chip) sits on the
  control's text baseline or vertical centre, never at the top of a taller box.
- **No magic offsets.** Fix misalignment by using the kit's sizes and the
  token spacing, not negative margins or pixel nudges; a needed offset is a
  named token or kit option with a comment.
- **Prove it.** A layout change gets a Playwright check that compares the
  bounding boxes (top / bottom / height of a control and its button; left
  edges of a column) and re-captured parity pairs.

## 4. Icons

- **Icons are SVG from the shared icon sets, never text glyphs.** No ⟳ ↻ ✕ ×
  ＋ ▾ ▸ ⌕ ◇ ⊞ ⤢ ✓ ○ ⋯ (or any other character) drawn as an icon: at body
  size they render 9-11 px and look broken. Genuine text is fine: `⎇` branch
  marker, `⌘ ⇧ ⌃ ⌥` in shortcuts, `·`, `→`, `—`.
- Sets: `desktop/src/components/icons.ts` `ICONS` (24x24 grid, rail, 18 px,
  `strokeIconStyles`) and `BAR_ICONS` (16x16 grid, everything else, 16 px,
  `barIcon()` + `barIconStyles`); the kit draws its own SVGs inside its
  components. Monochrome stroke, `currentColor`, stroke 1.6, round caps; muted
  by default, accent when active. No coloured tiles. New icons are added to
  `icons.ts` from the sketch's `<symbol>`s.
- **Size:** a 16 px glyph in a hit target of at least 28 px (absolute minimum
  24 px); 18 px in the rail. Spinners are the kit's, at 16 px.
- **Icon-only buttons** (`nsb-icon-button`, or the app's `.btn.icon` /
  `.ib` + `barIcon()`) always have a tooltip (`title`) and an accessible name
  (`label` / `aria-label`).
- Guarded by `desktop/tests/ui-rules.test.ts` (all of `desktop/src` but the
  generated `ipc/bindings`) and `ui/tests/ui-rules.test.ts` (`ui/src`, the
  gallery): a glyph used as an icon, or an action label / `title` /
  `aria-label` / item `label:` `title:` `text:` ending in "…", fails the
  tests with file:line.

## 4a. No "…" on actions

Button and menu-item labels never end in "…": say what happens. "Pull image",
"Set key", "Clean up", "Kill", "Open folder", "Import sandbox.yml",
"New sandbox", "Reset secret store", "Upload". "…" is allowed only in
placeholders ("Filter projects…") and in-progress or status text
("Loading…", "Waiting for output…", "Creating…"). Guarded by the same test.

## 5. Tokens and theming

- Colours, spacing, radii, shadows and motion come only from tokens
  (`ui/src/tokens.css`). No hard-coded hex,
  px durations or easings in components.
- Kit components read tokens through private `--_*` names with dark fallbacks;
  keep that pattern.
- Check dark and light both, for every change.

## 6. Motion (subtle)

- Durations: fast 120 / base 200 / slow 320 ms (`--motion-fast|base|slow`).
- Easings: the Material 3 set (`--ease-standard`, `--ease-emphasized`,
  `--ease-decelerate`, `--ease-accelerate`). No bounce, no overshoot.
- Reduced motion (`prefers-reduced-motion`, or `data-motion="reduce"` on
  `<html>`): no movement or scale; every transition is a 120 ms opacity fade.
- Sheet: 24 px slide + fade.

## 6a. Notifications: `notify()`, never page toasts

- Something finished or failed → `notify({ tone, title, detail?, action?, source? })`
  from `desktop/src/notices.ts`; a caught error → `notifyError(doing, err)`
  from `desktop/src/errors.ts` (plain words, raw code only in the bell;
  every error toast has **Copy details**, which copies that raw text).
  `tone`: success / info hide after 4 s; warning / error, and any toast with
  an `action: { label, run }`, stay until dismissed.
- The shell's `nsb-app-toaster` is the only place that draws `nsb-toast`
  (bottom right, max 3, "+N more" opens the bell); every notification is also
  in the bell. Never render a toast, an inline "saved" note or an action-error
  strip in a page (guard: `desktop/tests/notify.test.ts`).
- Inline stays only for: validation next to its field, errors inside an open
  dialog/sheet, progress, and page states (load failed, empty, unsupported,
  read-only, runtime banner).
- An error shown inline (inside a dialog or sheet, a page state, a failed
  start-up step, the terminal) is `errorText(err)` from `errors.ts`, never
  `toApiError(err).message` or an ApiError's `.message` (guard in
  `desktop/tests/notify.test.ts`, allowlist with reasons).
- The toaster is a manual popover and moves into the newest open kit modal,
  so toasts are drawn and clickable above dialogs and sheets.
- Instant-apply controls (switches, selects, sliders in Settings) show no
  "saved" toast; only their failure is notified.
- Title: one plain sentence, no trailing period ("Volume pgdata created",
  "Could not remove pgdata"). No `snake_case:` codes, no secret values (name
  the key, never its value).

## 6b. Field validation

Every input says what it holds, and a wrong value is never quietly replaced.

- **Every input has a kind.** Each `nsb-text-field` / `nsb-combobox` gets its
  rule from the one table, `desktop/src/validation.ts` (`RULES`), through
  `${fieldRules(RULES.x)}`: the kit `kind` (`integer`, `decimal`, `name`,
  `env-name`, `git-ref`, `path`, `url`, `text`), `min` / `max` / `step`,
  `maxlength`, `required` and a `validate(value) => string` hook. A field with
  no rule is a filter or search: mark it `<!-- free text: <reason> -->` right
  above it. Guard: `desktop/tests/ui-rules.test.ts` fails on a field with
  neither.
- **Block wrong characters while typing.** The kit drops what the kind
  can't hold (letters in vCPUs do nothing; pasted text is filtered with a
  short note). Never re-implement this in a screen.
- **Show the reason under the field**, in plain words, once the field was
  left or the form was sent (`reportValidity()`); never a toast, never a
  page-level alert for a field's own rule.
- **Never fall back silently.** A typed value that breaks its rule stays as
  typed with its message; it is not swapped for the agent default, clamped or
  dropped (only the stepper and ↑ / ↓ clamp to `min` / `max`).
- **Disable submit while invalid.** Create / Save / Set / Pull stay off while
  any field fails its rule (check the state with `problem(value, rule)`, the
  kit's own `fieldProblem`); Settings saves only a valid value.
- **Mirror the rule in Rust** (`desktop/src-tauri/src/validation.rs`): the
  backend never trusts the UI and answers `"<Field>: <same message>"`.
- **The table** (`RULES`): vCPUs integer 1 … host CPUs; memory decimal, step
  0.5, 0.5 … host RAM (GB; `,` is taken as the decimal separator; a saved
  or agent value off the step or above the RAM is adjusted with a note
  under the field); timeout integer ≥ 1, blank = none; scrollback
  1,000 … 100,000; shared volume size integer 1 … 1,024 (GB); sandbox / volume names `name`, 1–63, not `.` / `..`,
  starting with a letter or digit; secret names `env-name`, ≤ 63; branch
  `git-ref` + the `git check-ref-format` subset; model any value without
  spaces or control characters, ≤ 128 (one outside the agent's list only
  gets a non-blocking note: "Not in this agent's model list. It's passed to
  the agent as written."); `--use-env` keys `env-name`, ≤ 128; env / key names `env-name` + the reserved
  list; env / key / secret values ≤ 32 KiB, no NUL; image reference
  (`referenceError`); project a full path to an existing folder; prompt
  required in Headless, ≤ 32 KiB. Host limits come from `app_bootstrap`
  (`setHostLimits`).
- **Tests:** one case per rule in `desktop/tests/validation-cases.json` (run
  by Vitest `tests/validation.test.ts` and the Rust `validation` tests, so
  both answer the same message), and one e2e per form (letters do nothing,
  out of range shows the message and disables submit).

## 7. Copy

"New sandbox", never "New agent". Sentence case for labels, titles, buttons.

## 8. No mock data, and test hygiene

- The app has no mock. `desktop/scripts/assert-no-mock.mjs` (run by
  `npm --prefix desktop run build`) fails if the Playwright stub reaches `dist/`.
- Tests use the Vitest IPC stub (`desktop/tests/support/ipc.ts`) and the
  Playwright stub (`desktop/e2e/support/`, injected by `openScreen`).
- Tests never touch the real HOME, `~/.nanosandbox`, the secret store or the Keychain (use
  `NANOSB_HOME=$(mktemp -d)`); provider key values never cross IPC.

## 9. Known kit limits (do not work around silently)

- The kit's own `toast()` toasts are inert behind an open modal (`nsb-dialog` /
  `nsb-sheet`); the app's toaster (`nsb-app-toaster`) works around it by
  moving its stack into the open modal.
- `nsb-tooltip` `aria-describedby` does not reach the inner focusable of a kit
  host (`nsb-icon-button`, `nsb-button`); give the host a `label`.
- Overlay `close` does not bubble: listen on the dialog or sheet itself.
- Native form behaviour (submit, reset, fieldset) is verified in browsers only,
  not in happy-dom (`desktop/e2e/kit-form.spec.ts` covers it in Chromium and
  WebKit).
- WebKit (the macOS WebView): field, overlay, toast and combobox specs also
  run in Playwright's `webkit` project (`--project=webkit`); a new spec of
  that kind goes into its `testMatch` in `desktop/playwright.config.ts`.
- Enter in a kit text field does not submit its `<form>` (the input is in the
  field's shadow root): handle Enter on the field and call `form.requestSubmit()`.
- Playwright: content slotted into a kit host is not inside the host's inner
  `<nav>` / `<dialog>`, so `getByRole("navigation").getByRole("button")` finds
  nothing; locate slotted items from the host (`locator("nsb-dialog")`).

## 10. Verify

```bash
npm --prefix ui ci && npm --prefix ui test && npm --prefix ui run build   # incl. 32 KB gz gate
npm --prefix desktop ci && npm --prefix desktop test
npm --prefix desktop run build                                            # tsc + vite + no-mock gate
npm --prefix desktop run test:e2e
NSB_PARITY=1 npm --prefix desktop exec playwright test e2e/parity.spec.ts # parity captures (see parity/README.md)
npm --prefix ui run dev                                                   # gallery: /gallery.html
```

Docs move with the change: update `docs/desktop-ui.md`, `ui/README.md` and
`docs/desktop.md` when rules or components change.

## 11. Rebuild the local app (save disk space)

A worktree's `target/` grows to 5–13 GB after a few builds and test runs.
When asked to rebuild the local Tauri app, or when `df -h /` shows under
~8 GB free, rebuild from a clean slate:

```bash
# 1. Stop only the dev app this session started (its task / pid), not other sessions' apps.
# 2. Free space — this worktree only:
cargo clean                          # this worktree's target/
rm -rf desktop/dist ui/dist
npm cache clean --force              # ~/.npm/_cacache (re-downloads as needed)
df -h /
# 3. Rebuild the runtime helper (release) and sign it for Hypervisor.framework:
LIBKRUN_LIB_DIR=<your libkrun build dir> \
  cargo build --release -p nanosb-cli --bin nanosb-runtime
codesign --force --sign - --entitlements entitlements.plist target/release/nanosb-runtime
# 4. Start the app (debug build) against a scratch home:
NANOSB_HOME=$HOME/.nanosandbox-dev NANOSB_RUNTIME_BIN=$PWD/target/release/nanosb-runtime \
  npm --prefix desktop run tauri dev
```

- Never delete another worktree's `target/`, `~/.nanosandbox` (images, VMs)
  or the Playwright browsers (`~/Library/Caches/ms-playwright`): other
  sessions and the e2e suite use them.
- Build only what you run: the runtime in release, the app and tests in
  debug. No other `--release` builds.
- Uncommitted UI work meant for the build must be in this worktree (commit
  it here) before step 4; `tauri dev` builds the working tree.
- While other agents keep editing this worktree, don't use `tauri dev`: its
  watcher rebuilds and restarts the app on every source change. Build a
  standalone app instead and run a copy, so edits and `cargo clean` can't
  touch it:
  `npm --prefix desktop run tauri -- build --debug --no-bundle`, copy
  `target/debug/nanosb-desktop` and the signed `target/release/nanosb-runtime`
  to `$HOME/.nanosandbox-dev/app/`, then start it with `NANOSB_HOME` and
  `NANOSB_RUNTIME_BIN` pointing there. Replace those copies with
  `cp` to a temp name + `mv` (a new file), never `cp` over them: a running
  helper or sandbox supervisor executes that file, and overwriting it in
  place can make macOS kill it (invalid code signature).
- After a long test run (`cargo test` across crates) clean again if space is
  low; the next build is cold (~2 min runtime, ~1 min app).
