# Desktop UI guidelines

How to build UI for Nanosandbox Desktop. The agent-facing version is the
project skill
[`.claude/skills/nanosandbox-desktop-ui/SKILL.md`](../.claude/skills/nanosandbox-desktop-ui/SKILL.md);
keep the two in agreement. Architecture and runtime notes are in
[`desktop.md`](desktop.md); the kit's API is in [`ui/README.md`](../ui/README.md).

## The look

The values, icons and robots are in this repository, and nothing is read from
elsewhere at build time.

- **Tokens**: `ui/src/tokens.css` is the one place for colours, type, sizes
  and radii, dark and light. The app has no
  token file of its own.
- **Type**: Space Grotesk for the UI, JetBrains Mono for names, ids, paths
  and keys. Titles of a page are large and sit on the title line.
- **Surfaces**: the page is the darkest layer; panels (the menu, a table, the
  terminal, the sandbox panel) lie on it with a 1 px line and a large radius.
  Buttons are pills, fields and lists have a medium radius.
- **Colour**: coral is for the one main action, the current item and focus.
  States are green, amber and red, always with a word.
- **Layout**: a thin top strip (window controls only), the menu as a floating
  panel at the left (search, pages, projects, library; the account button and
  the bell at its foot), then the page: title line, filters, content.
  Details open in a panel over the page's right side; a form is a dialog or a
  sheet.
- **Tables** have their bulk actions on the title line and pages at the foot
  (`pager.ts`).

## Sketch first

`desktop/design/sketches/index.html` says what each screen of the app holds and
does, and `desktop/design/sketches/ui-kit.html` the same for the kit. They were
drawn before the app took its present look: where colours, type, shapes or the
place of the menu, the toolbar and the details differ, *The look* and the app
pictures in `desktop/design/parity/` win. Change the sketch first for a new
screen or flow, get it approved, then change the app or kit. A UI change
re-captures the affected pairs in `desktop/design/parity/` and keeps that
folder's list of remaining differences current.

## The kit

`@nanosandbox/ui` (`ui/`) holds the design tokens and the `nsb-*` Lit
components. Every form control in the app comes from it (Settings rows through
`findRow()` in `settings-row.ts`; since Task 34 also the New sandbox sheet,
Import sheet, Secrets, the drawer's Env tab, the Sandboxes filter, the palette
and the project menu): `desktop/tests/ui-rules.test.ts` fails on a raw
`<input>`, `<select>`, `<textarea>` or `<datalist>` in
`desktop/src/components` (an exception needs a written reason in its
allowlist). Do not hand-roll a
control the kit already has. If a control is missing, add it to the kit: draw it
in `ui-kit.html`, add `ui/src/<name>.ts`, export it (index, `KIT_TAGS`,
`package.json` `exports`), show it in `gallery.ts`, add `ui/tests/<name>.test.ts`,
and stay under the 32 KB gz size gate (`npm --prefix ui run build`).

Import per-component entries in the app (`@nanosandbox/ui/button`), never the
index: the app still defines an `nsb-*` tag of its own (`nsb-split-button`)
and defining a tag twice throws.

| Tag | Use it for |
|-----|------------|
| `nsb-button` | Any action. One `filled` per view; `danger solid` only to confirm a destructive act; `text` for a list row's one plain action (Connect, Add token). |
| `nsb-icon-button` | A glyph-only action (always with a `label`). |
| `nsb-text-field` | Free text, secrets, numbers with units, search, several lines (`multiline`). |
| `nsb-select` | One of a known list; never a native `<select>`. |
| `nsb-combobox` | Free text with suggestions (model, project, key name); never a native `<datalist>`. `inline` keeps the list in the page below the field and fires `pick` for the option that was taken. |
| `nsb-switch` | An instant on/off setting (no Save button). |
| `nsb-checkbox` | Choices in lists, tables, dialogs; mixed for "some". |
| `nsb-segmented` | 2-4 exclusive options side by side. `pills` shows the choices as pills that wrap. |
| `nsb-slider` | A bounded number where the range matters. |
| `nsb-shortcut-field` | A keyboard shortcut (key caps); click records the next combination, refusals say why. |
| `nsb-card` | A group of rows or a stat tile; `empty` for empty states. `heading` / `hint` slots take markup (the Settings search mark). |
| `nsb-section` | A screen or Settings section heading with actions. |
| `nsb-disclosure` | A panel or drawer section that folds: chevron, title, count, a dot for changes not applied; its list button stays on the header line; `persist` remembers the open state. |
| `nsb-divider` | Hairlines between rows, groups, toolbar items. |
| `nsb-splitter` | A drag handle that resizes the region next to it (keyboard too). |
| `nsb-row` | Every form or Settings line (the row rule below). |
| `nsb-chip` | Short status or id labels; `source` for credential sources; `interactive` (+ `haspopup`) for a count that opens a sheet (the panel's Env / MCP / Snapshots). |
| `nsb-badge` | A count or "new" dot on a rail item or tab. |
| `nsb-status-dot` | A sandbox's state next to its name. |
| `nsb-tooltip` | Naming an icon button (label + shortcut), or the reason behind a list row's warning icon (`wrap`; `rowWarning()` in `desktop/src/components/row-warning.ts`, never a cut-off reason line); never interactive content. |
| `nsb-toast` | Something finished or failed, out of the way. In the app only through `notify()` (see Notifications). |
| `nsb-banner` | A problem with the app itself, under the top strip. |
| `nsb-progress` | Work under way; determinate when known. |
| `nsb-step` | One row of a step list (the startup screen): status icon, label, one line of detail, a bar while it copies; the fix slotted under it. |
| `nsb-skeleton` | First loads over 300 ms, shaped like the content. |
| `nsb-dialog` | A short modal decision, above all a destructive confirm (`tone="danger"`; a view's confirm goes through `renderConfirmDialog` in `desktop/src/components/confirm-dialog.ts`, never a hand-rolled scrim). |
| `nsb-menu` | Row actions and overflow lists anchored to a button. |
| `nsb-sheet` | Forms and detail needing more room than a dialog. |
| `nsb-tabs` | Views of one thing (Overview / Logs / Files). |
| `nsb-nav-list` / `nsb-nav-item` | A list of places in a sheet or a side column. |
| `nsb-table` | Records with columns, selection and row actions. |

## The row rule

In Settings sections and every other form, each line is one `nsb-row`: the
label, with its help text under it, on the **left**; the control (select,
field, switch, segmented control, slider, button) at the **right end**. Help
text never goes under the control. The control takes at most 65 % of the row.

Every input-type control in a row (text, number, select, combobox, slider, segmented
control, shortcut field) has one width, `--nsb-control-width: 280px` (a size token in
`ui/src/tokens.css`, the same in both themes; full width under the label below
the row's 480 px wrap point), so the controls of a card share one left and one
right edge. Switches and checkboxes sit at the right end; buttons align right.
Screens set no width of their own on these controls. Several input controls in
one row break the edge: give each its own row (the terminal's *Cursor* and
*Cursor blink*). A number field right-aligns its placeholder ("Agent default",
"No timeout") and its value alike, next to the unit, a muted suffix
("seconds"), so nothing moves when you type or clear it.
Hand-rolled form grids (the New sandbox sheet) fill one field column, so their
controls share a left and right edge too.

```text
Right
+----------------------------------------------------------------+
| Default agent                                  [ claude      v ] |
| Used when a new sandbox does not name one.                       |
+----------------------------------------------------------------+

Wrong
+----------------------------------------------------------------+
| Default agent  [ claude v ]                                      |
|                Used when a new sandbox does not name one.        |
+----------------------------------------------------------------+
```

```html
<nsb-row label="Default agent" help="Used when a new sandbox does not name one.">
  <nsb-select .options=${agents} .value=${agent}></nsb-select>
</nsb-row>
```

## Alignment

Check alignment on every change, at a wide and a narrow width: a control and
the button beside it share one height and centre (same kit size); labels,
controls, group titles, columns and help in a section share one left edge,
and controls and buttons one right edge; text beside a control sits on its
baseline or centre. Fix it with kit sizes and token spacing, never negative
margins or pixel nudges, and prove it with a Playwright bounding-box check
plus re-captured parity pairs. Full rule: the skill's §3a.

## Notifications

One place for them (`desktop/design/sketches/toast-variants.html`, variant A;
sketch screen 5d). A page that has to tell the user something finished or
failed calls `notify()` from `desktop/src/notices.ts`, never a toast or
an inline "saved" / error strip of its own:

```ts
import { notify } from "../notices";
import { notifyError } from "../errors";

notify({ tone: "success", title: `Volume ${name} created`, detail: "Managed by Nanosandbox" });
notify({ tone: "warning", title: "Drag-and-drop unavailable", detail });
try { await volumeRemove(name); } catch (err) { notifyError(`Could not remove ${name}`, err); }
```

- `tone`: `success` | `info` (hide after 4 s, paused while hovered or
  focused) | `warning` | `error` (stay until dismissed). A toast with an
  `action` (`{ label, run }`, one button) also stays.
- `title`: one plain sentence, sentence case, no trailing period; `detail`
  the second line (what to do, the numbers).
- `notifyError(doing, err)` words a caught error plainly (`desktop/src/errors.ts`):
  `doing` is the title ("Could not remove pgdata"), the detail is one sentence
  for the class of failure (runtime not reachable, timeout, permission, not
  found, conflict), runtime refusals get their own title and action (disk full
  → *Not enough disk space to start a sandbox*, "785 MB free, 2 GB needed.",
  **Open storage**). The raw `Code: message` stays in the bell entry; no
  `snake_case:` prefix reaches the UI. Every error toast has **Copy
  details**, which copies that raw text (for a bug report) and says
  "Copied" for a moment.
- Never put a secret or provider key value in a notification: name the key.
- The shell's one toaster (`nsb-app-toaster`) draws them bottom right, above
  the status bar, newest at the bottom, at most 3 ("+N more" opens the bell);
  the bell keeps every one. It is the only place that draws `nsb-toast`
  (guarded by `desktop/tests/notify.test.ts`).
- An error shown inline (dialog, sheet, page state, failed start-up step,
  terminal) goes through `errorText(err)`: never a raw `.message`.
- Instant-apply Settings controls show no "saved" toast; only a failure is
  notified.
- Toasts stay clickable above an open dialog or sheet: the stack is a manual
  popover that moves into the newest open kit modal.
- Inline messages stay only for validation next to its field, errors inside
  an open dialog or sheet, progress, and page *states* (loading failed,
  empty, unsupported, read-only, the runtime banner).

## Field validation

Every field validates what is typed into it, the same way everywhere. The
rules live in one table, `desktop/src/validation.ts` (`RULES`), and every
form uses it; the backend checks the same values again in
`desktop/src-tauri/src/validation.rs` with the same messages.

- **Every input has a kind.** A kit text field or combobox gets its rule
  through `${fieldRules(RULES.x)}`: the kit's `kind` (`integer`, `decimal`,
  `name`, `env-name`, `git-ref`, `path`, `url`, `text`), bounds, length and a
  field-specific check. Filters and searches are marked
  `<!-- free text: <reason> -->`. `desktop/tests/ui-rules.test.ts` fails on a
  field with neither.
- **Wrong characters never get in.** The field blocks them while typing
  (letters in Timeout do nothing); pasted text is filtered and a short note says
  characters were left out.
- **The reason shows under the field**, once you leave it or press the
  form's button: "Use a value from 1 to 10", "Use steps of 0.5", "Can't
  contain ..".
- **Nothing falls back silently.** An invalid value stays as typed with its
  message; it is never swapped for a default or clamped (only the stepper and
  ↑ / ↓ stop at the bounds).
- **Submit stays disabled** while a field is invalid (Create, Save, Set,
  Pull); Settings saves only valid values.

| Field | Rule |
|---|---|
| Size | one of three, off when this computer has less ([Sandbox sizes](desktop.md#sandbox-sizes)) |
| Timeout (s) | integer ≥ 1 (blank = none) |
| Scrollback | integer 1,000 … 100,000 |
| Shared volume size (GB) | integer 1 … 1,024 |
| Sandbox / volume name | `name` kind, 1–63, not `.` / `..`, starts with a letter or digit |
| Secret name | `env-name` kind, at most 63 |
| Branch | `git-ref` kind + the `git check-ref-format` subset (no `..`, `//`, `@{`, leading `-`, a part starting with `.` or ending in `.lock`) |
| Model | no spaces or control characters, at most 128; one outside the agent's list is accepted with a note ("Not in this agent's model list. It's passed to the agent as written.") |
| Environment key (`--use-env`) | `env-name` kind, at most 128 |
| Env / provider key names | `env-name` kind + the reserved list |
| Store entry Name (Secrets, Environment) | required, at most 128, not blank, no space at the start or end, no control characters; unique in its store |
| Store entry Variable | required, `env-name` kind, at most 128, not reserved |
| Env / key / secret values | at most 32 KiB, no NUL |
| Image reference | not empty, no spaces |
| Project | a full path (`/` or `~`) to an existing folder |
| Prompt | required in Headless, at most 32 KiB |
| Filters / search | free text |

Host limits come from `app_bootstrap`. Tests: one case per rule in
`desktop/tests/validation-cases.json`, run by both Vitest and the Rust tests,
and one e2e per form.

## Create and edit flows

Creating or editing something opens a dialog (`nsb-dialog`, short) or a sheet
(`nsb-sheet`, more room). A form never appears inline above a list.

## List buttons on the title's line

A button that acts on a list or table (*Add catalog*, *Add skills*, *New
conversation*) sits on the title's line above it, at the right end: in a
sheet the kit's `actions` slot (before Close), under tabs the kit tabs'
`actions` slot (the tabs' line), in a page the page head, in a panel or
drawer section its heading row. An empty list gets one line of help, not a
note plus an empty state. Never a button row under the list
items. A sheet's `footer` holds only the buttons of its form (Cancel / Save).

## Icons

Icons are SVGs from the shared sets, never text characters. A ⟳, ✕, ＋, ▾, ⌕,
⤢, ✓ or ⋯ typed into a button renders at body size, 9-11 px, and looks broken.
Genuine text keeps its characters: the `⎇` branch marker, `⌘ ⇧ ⌃ ⌥` in
shortcuts, `·`, `→` and `—`.

The sets live in `desktop/src/components/icons.ts`: `ICONS` for the main rail
(24x24 grid, 18 px) and `BAR_ICONS` for everything else (16x16 grid, 16 px,
drawn with `barIcon()`). All are monochrome strokes in `currentColor`, 1.6
wide with round caps; muted by default, accent when active; no coloured tiles.
The kit's components draw their own SVGs.

A 16 px icon sits in a hit target of at least 28 px (never under 24 px); the
rail uses 18 px. Spinners are the kit's, at 16 px. Every icon-only button has a
tooltip (`title`) and an accessible name (`label` or `aria-label`).

## Short labels, no shortcuts

A button or menu item has one or two words, three at most, and starts with what
it does: "Create", not "Create & open terminal". What else happens goes into the
tooltip, the row's help or the dialog's text. A choice that loses something still
says so: "Remove without saving".

A label never shows a keyboard shortcut. Shortcuts differ by system (⌘ on macOS,
Ctrl+Shift elsewhere) and by the user's own bindings. They are in tooltips
(`withHint()`), in the command palette's list and in Settings → Keyboard shortcuts.
`desktop/tests/ui-rules.test.ts` checks both rules for labels written in the source.

## Tooltips on icon buttons

A button that shows only an icon has a tooltip of one to three words that says
what it does. No exceptions. The accessible name may say more: `<nsb-icon-button
label="Delete orders.csv" tip="Delete">`. On a disabled button the tooltip says why
it is off.

Give a raw element a `title`; `nsb-icon-button` sets its own. The one
`nsb-title-tooltips` in the shell draws every `title` in the look of `nsb-tooltip`:
after 250 ms of hover, at once when another one just closed, and at once on keyboard
focus. It takes the `title` off meanwhile, so the system doesn't draw a second one.
`desktop/e2e/tooltips.spec.ts` looks for icon buttons without one on every screen.

## No "…" on actions

A button or menu item says what it does and never ends in "…": "Pull image",
"Set key", "Clean up", "Kill", "Open folder", "Import sandbox.yml",
"New sandbox", "Reset secret store", "Upload". The ellipsis belongs only in
placeholders ("Filter projects…") and in text that reports work in progress
("Loading…", "Waiting for output…", "Creating…").

`desktop/tests/ui-rules.test.ts` (and `ui/tests/ui-rules.test.ts` for the kit)
enforce both rules: it scans every app source (`desktop/src`, minus the
generated `ipc/bindings`; for the kit `ui/src` and the gallery) and fails on a
glyph used as an icon, or on an action's label, tooltip (`title`), accessible
name or menu-item `label:` / `title:` / `text:` ending in "…", naming file and
line.

## Tokens and theming

Colours, spacing, radii, shadows and motion come only from tokens
(`ui/src/tokens.css`). No hard-coded hex in
components. Check dark and light for every change.

## Motion

Subtle, Material 3: durations fast 120 / base 200 / slow 320 ms, the M3
easings, no bounce. Reduced motion (OS setting, or `data-motion="reduce"` on
`<html>`) removes movement and scale; every transition becomes a 120 ms opacity
fade. A sheet slides 24 px and fades.

## Copy

"New sandbox", never "New agent". Sentence case.

## Tests and mock data

The app has no mock: `npm --prefix desktop run build` runs
`desktop/scripts/assert-no-mock.mjs`, which fails if the test stub reaches
`dist/`. Tests use the Vitest IPC stub (`desktop/tests/support/ipc.ts`) and the
Playwright stub (`desktop/e2e/support/`). Tests never touch the real HOME,
`~/.nanosandbox` or the Keychain, and provider key values never cross IPC.

## Known kit limits

- The kit's own `toast()` toasts are inert behind an open `nsb-dialog` /
  `nsb-sheet`; the app's toaster works around it by moving its stack into
  the open modal (`nsb-app-toaster`).
- `nsb-tooltip` `aria-describedby` does not reach the inner focusable of a kit
  host; the host's `label` carries the name.
- Overlay `close` does not bubble: listen on the dialog or sheet itself. To
  move the focus after one, wait for `closed`, never for a time.
- Native form behaviour (submit, reset, fieldset) is only verified in browsers
  (`desktop/e2e/kit-form.spec.ts`, Chromium and WebKit).
- Playwright's `webkit` project (the macOS WebView's engine) runs the field
  behaviour, overlay focus, toast-over-dialog and combobox specs; its undo
  keeps a whole test in one group, so there only "the insert is undoable" is
  checked (`ui/README.md`).
- Enter in a kit text field does not submit its `<form>` (the input is in the
  field's shadow root): handle Enter on the field and call `form.requestSubmit()`.
- In Playwright, content slotted into a kit host is not inside the host's inner
  `<nav>` or `<dialog>`: locate slotted items from the host
  (`locator("nsb-dialog").getByRole("button", …)`).

## Verification

```bash
npm --prefix ui ci && npm --prefix ui test && npm --prefix ui run build
npm --prefix desktop ci && npm --prefix desktop test
npm --prefix desktop run build
npm --prefix desktop run test:e2e
NSB_PARITY=1 npm --prefix desktop exec playwright test e2e/parity.spec.ts
```

Gallery: `npm --prefix ui run dev`, then `/gallery.html`. Parity captures are
described in [`desktop/design/parity/README.md`](../desktop/design/parity/README.md).

## Rebuilding the local app

To save disk space, rebuild the local Tauri app from a clean slate: stop the
dev app, run `cargo clean` in the worktree, remove `desktop/dist` and
`ui/dist`, `npm cache clean --force`, rebuild and sign the runtime helper
(`cargo build --release -p nanosb-cli --bin nanosb-runtime`, then `codesign`
with `entitlements.plist`) and start `npm --prefix desktop run tauri dev`
with a scratch `NANOSB_HOME` and `NANOSB_RUNTIME_BIN`. Never remove another
worktree's `target/`, `~/.nanosandbox` or the Playwright browsers. The exact
commands are in `.claude/skills/nanosandbox-desktop-ui/SKILL.md` §11.
