# @nanosandbox/ui

The Nanosandbox UI kit: design tokens and small `nsb-*` web components built
on [Lit](https://lit.dev) only. It is a dependency of the desktop app (`desktop/`); screens migrate onto it
as they are touched. The web app can install it later. The binding visual and behaviour reference is
the gallery sketch (its content and behaviour; the look is `src/tokens.css`)
[`desktop/design/sketches/ui-kit.html`](../desktop/design/sketches/ui-kit.html).
The app-level UI guidelines are in [`docs/desktop-ui.md`](../docs/desktop-ui.md).

```bash
npm --prefix ui ci
npm --prefix ui test          # Vitest + happy-dom
npm --prefix ui run build     # tsc, library build, size gate
npm --prefix ui run dev       # gallery at http://localhost:5173/gallery.html
```

## Using it

Consumers import the TypeScript sources directly through Vite (no prebuild):

```ts
import "@nanosandbox/ui/tokens.css";   // once, at the app root
import "@nanosandbox/ui/button";       // registers <nsb-button>
import "@nanosandbox/ui/row";          // registers <nsb-row>
```

Import **per-component entries** in an app that already defines some
`nsb-*` names of its own (the desktop app has its own
`nsb-split-button`): the `.` entry registers every tag in the
kit, and defining a tag twice throws.

Lit is a **peer dependency** (`lit` 3.3.3), so an app keeps a single Lit.

## Components

One line each: what it is and when to reach for it. Every component has its
states in the gallery; the doc comment at the top of its file is the API.

| Tag | Use it for |
|-----|------------|
| `nsb-button` | Any action. One `filled` per view; `danger solid` only for a destructive confirm; `text` for a list row's one plain action (Connect, Add token). |
| `nsb-icon-button` | A glyph-only action in toolbars and rows (always has a `label`). |
| `nsb-text-field` | Free text, secrets (password), numbers with units, search, several lines (`multiline`). |
| `nsb-select` | Picking one of a known list (agents, models); never a native `<select>`. |
| `nsb-combobox` | Free text with suggestions (a model, a project path, a key name): filters as you type, the list at least the field's width, long values cut with … and a tooltip; never a native `<datalist>`. `inline` keeps the list in the page below the field and fires `pick` for the option that was taken. |
| `nsb-switch` | An instant on/off setting (no Save button). |
| `nsb-checkbox` | Choices in lists, tables and dialogs; mixed for "some". |
| `nsb-segmented` | 2–4 exclusive options shown side by side (layout, theme). `pills` shows the choices as pills that wrap. |
| `nsb-slider` | A bounded number where the range matters (memory, vCPUs). |
| `nsb-shortcut-field` | A keyboard shortcut as key caps (`mac`: ⌃⌥⇧⌘); click or Enter records the next combination, Esc cancels, Backspace clears; `check(combo)` refuses one with a reason; `digits` picks modifiers for 1–9. Value: canonical `"Meta+Shift+KeyK"` (`KeyboardEvent.code` names; a letter is the one the layout types, other keys are physical). `shortcutParts` / `shortcutText` format a binding. |
| `nsb-card` | A group of rows or a stat tile; `empty` for an empty state. `heading` / `hint` are strings, or the `heading` / `hint` slots for markup (a search `<mark>`). |
| `nsb-section` | A screen or Settings section heading with actions. |
| `nsb-disclosure` | A panel or drawer section that folds: chevron, title, count, a dot for changes not applied; its list button stays on the header line; `persist` remembers the open state. |
| `nsb-divider` | Hairlines between rows, groups and toolbar items. |
| `nsb-splitter` | A vertical drag handle between two regions (`role="separator"`): drag, ←/→ 16 px, Home/End, double-click `reset`; `value` is the size the host gives the region. |
| `nsb-row` | Every form or Settings line: label + help left, control at the right end. |
| `nsb-chip` | Short status or id labels (`running`, a branch); `source` for credential sources. `interactive` makes it one button (focus ring, Enter / Space; `haspopup` → `aria-haspopup`) for a count that opens a sheet. |
| `nsb-badge` | A count on a rail item or tab, or a "new" dot. |
| `nsb-status-dot` | A sandbox's state next to its name (running, starting, error, stopped). |
| `nsb-tooltip` | Naming an icon button (label + shortcut), or the reason behind a warning icon (`wrap`: wraps at 240 px); never interactive content. |
| `nsb-toast` / `toast()` | Telling the user something finished or failed, out of the way (bottom right); tones success / info / warning (amber bar, triangle) / error. |
| `nsb-banner` | A problem with the app itself (runtime down, old runtime), under the title bar. |
| `nsb-progress` | Work under way: linear or circular, determinate when we know. |
| `nsb-step` | One row of a step list (the startup screen): status icon (pending, running spinner, done, warning, failed, skipped), label, one line of detail, a bar with `value`; slotted fix under it. |
| `nsb-skeleton` | First loads over 300 ms, shaped like the content. |
| `nsb-sparkline` | The last minutes of a metric inside a stat cell: 18 px line + soft fill, no axes, scaled to `max` (default the largest value), never animated; `label` names it, the number stays as text beside it. |
| `nsb-dialog` | A short modal decision, above all a destructive confirm (`tone="danger"`). |
| `nsb-menu` | Row actions and overflow (`…`) lists anchored to a button. |
| `nsb-sheet` | Forms and detail that need more room than a dialog, page still in view (side or bottom). Slot `actions` puts list buttons (Add …) on the heading's line; `footer` holds the form's buttons. |
| `nsb-tabs` | Switching between views of one thing (a sandbox's Overview / Logs / Files). Slot `actions` puts the shown panel's buttons on the tabs' line. A `TabItem` takes `count`, and `dot` + `dotLabel` for an accent dot (tooltip and part of the tab's accessible name). `compact`: 6 px sides, 2 px apart, for a narrow drawer (the Sandboxes drawer's seven tabs at 420 px). |
| `nsb-nav-list` / `nsb-nav-item` | Places in the app: the main rail (`variant="rail"`) and the Settings sidebar. |
| `nsb-table` | Lists of records with columns, selection and row actions (sandboxes, images). |

### Known limitations

- **Tooltip descriptions and kit hosts.** `nsb-tooltip` sets
  `aria-describedby` on the slotted element, pointing at a hidden copy of its
  text. ID references do not cross shadow roots, so when the slotted element
  is a kit host (`nsb-icon-button`, `nsb-button`) the inner focusable does not
  get the description; the host's `label` carries the name instead. Planned
  fix: ARIA element reflection (`ariaDescribedByElements`) once the target
  WebViews support it across shadow roots.
- **Toasts behind a modal.** A new toast lifts the toaster into the top layer,
  so it is drawn above an open `nsb-dialog` / `nsb-sheet`, but a modal makes
  the page behind it inert: the toast is shown and announced, and its buttons
  work again once the modal closes. Each toast is its own live region
  (role=status, role=alert for errors); the toaster is not, so nothing is
  announced twice.

## Rules

- **Tokens only.** Components never hard-code a colour, size or duration;
  they read the public tokens from [`src/tokens.css`](src/tokens.css) through
  private `--_*` names with dark fallbacks (`src/internal/styles.ts`), so they
  also render inside an app whose own token file defines only part of the set.
- **Label left, control right.** In forms and settings every control sits in
  an `nsb-row`: label and help on the left, the control at the row's right end
  (≤ 65 % of the row). Help text goes under the label, never under the control.
- **One control width.** `nsb-text-field`, `nsb-select`, `nsb-combobox`, `nsb-slider` (track
  and value readout inside), `nsb-segmented` (segments share it equally) and
  `nsb-shortcut-field` are all `--nsb-control-width` wide: **280 px**, one size token in
  `src/tokens.css` (the same in dark and light). So every row of a card puts
  them at one left and one right edge. Below 480 px an `nsb-row` puts the
  control full width under its label (a container query on the row).
  `nsb-switch`, `nsb-checkbox` and buttons keep their own size at the row's
  right end. Apps set no widths of their own on these controls; set the token
  instead. A number field right-aligns its value and its placeholder ("Agent
  default") alike, next to the unit (a muted `suffix` 8 px after it), so
  nothing moves on the first keystroke or on clearing; the stepper is inside
  the same width.
- **Accessible by default.** Each component carries its role, `aria-*`,
  keyboard handling, a `:focus-visible` ring and a disabled state.
- **Form controls.** Value-holding controls (text field, select, combobox, switch,
  checkbox, segmented, slider, shortcut field) extend `src/internal/form-element.ts`: they
  are form-associated (`ElementInternals`), submit under `name`, reset to the
  value they had when first connected (`form.reset()`), are disabled by a
  `<fieldset disabled>`, and expose `checkValidity()` / `reportValidity()` /
  `validationMessage`. `required` makes an empty text field or select, or an
  unchecked checkbox, invalid (`valueMissing`); `description` (set by
  `nsb-row` from its help) is announced as the control's description. `focus()` on a
  text field or combobox focuses its input like a native one (caret at the
  end, nothing selected).
- **Errors.** `error` on `nsb-text-field`, `nsb-select` and `nsb-combobox` is the message
  string (shown under the control, announced, `customError` validity);
  `error` on `nsb-checkbox` is a **boolean** (the red state only, no message).
- **Input kinds and validation.** `kind` on `nsb-text-field` and
  `nsb-combobox` says what the field holds (`src/internal/field.ts`):

  | `kind` | Typing accepts | Value check |
  |---|---|---|
  | `text` (default) | anything | — |
  | `integer` | digits (`-` only when `min` < 0 or unset) | a whole number |
  | `decimal` (a `type="number"` field with no kind) | digits and one `.` (a `,` goes in as `.`) | a number; a multiple of `step` from `min` |
  | `name` | `A-Z a-z 0-9 . _ -` | — |
  | `env-name` | `A-Z a-z 0-9 _` | does not start with a digit |
  | `git-ref` | no whitespace, `~ ^ : ? * [ \` | — |
  | `path` | no control characters | — |
  | `url` | no whitespace | `http(s)://…` |

  Disallowed characters are blocked while typing (`beforeinput`; never
  during IME composition), and pasted or dropped text is filtered there too,
  with a short note under the field saying characters were left out. What is
  left of an insert (a decimal's `,` as `.`) goes in through
  `execCommand("insertText")`, so native undo (⌘Z) steps back over it: a
  typed key at once, a longer insert (paste, drop, fill) right after the
  event, since Chromium drops a nested execCommand inside it. So after a
  filtered paste, drop or fill the value lands one task later: tests wait
  for it (`expect.poll`, Playwright's `toHaveValue`). Without execCommand,
  when it refuses, or when the field lost the focus meanwhile (focus is
  never taken back), the text is set directly, with no undo step. Covered
  in Chromium and WebKit (the macOS WebView) by `desktop/e2e/kit-undo.spec.ts`
  (Playwright's `webkit` project), with a drop at the drop point and a
  decimal's pasted `,`; overlay focus trapping by `overlay-focus.spec.ts`.
  Engine limitation: Playwright's WebKit keeps a whole test's edits in one
  undo group (its synthetic keys never close one, so even typing split by an
  arrow key undoes at once); there the suite checks that the kit's insert is
  on the undo stack (⌘Z takes it out, ⌘⇧Z puts it back), not where a step
  ends. `required`,
  `maxlength`, `min` / `max` (number kinds) and the `validate(value) => string`
  hook (field-specific rules; "" when fine) are checked in that order by
  `fieldProblem(value, rules)` (exported from `text-field`, so an app can
  check its state with the same messages). The message shows under the field
  once it was left (blur; by a press, once that click is over, as the message moves what is
  under the pointer) or `reportValidity()` ran (no browser bubble), with `aria-invalid`;
  validity (`setValidity`) follows the value at all times, so a form refuses
  to submit. An app's `error` wins over it. A typed value is never changed:
  only the stepper and ↑ / ↓ clamp to `min` / `max`.
- **Events.** Controls fire `change` / `input` as `CustomEvent`s whose
  `detail` is typed (`{ value }` or `{ checked }`); they bubble and are
  composed. `nsb-dialog` / `nsb-sheet` fire `close` with `{ value }` (the
  `data-close` value of the element that closed it) on themselves only, like
  the native dialog's `close`: it does not bubble, so a dialog nested in a
  sheet never looks like the sheet closing. `closed` follows once the leave
  motion is over and the focus went back to what had it before: only then can
  the page behind take it (move it on there when that button is gone).
- **Motion is subtle** (Material 3 standard durations and easings, no
  bounce) and honours `prefers-reduced-motion` (and `data-motion="reduce"` on
  `<html>`): every transition becomes a 120 ms fade.
- **Only Lit at runtime.** No other dependency.

## Adding a component

1. Draw it in `desktop/design/sketches/ui-kit.html` first and get it approved.
2. Add `src/<name>.ts` (one file per component; class `Nsb<Name>`, tag
   `nsb-<name>`), with shared styles from `src/internal/`.
3. Export it from `src/index.ts`, add its tag to `KIT_TAGS`, and add a
   `"./<name>"` entry to the `exports` map in `package.json`.
4. Show it in every state in `gallery.ts` (`tests/gallery.test.ts` fails when a
   kit tag is missing from the gallery).
5. Add `tests/<name>.test.ts`: rendering, attributes, keyboard, events,
   disabled and aria — not snapshots.

`data-state="hover|focus|pressed"` on a component forces that visual state;
`data-state="open"` draws a select, menu, tooltip, dialog or sheet open in
place; an item's `state` (segmented options, tabs, table rows) draws that
item hovered or focused. These exist for the gallery, not for app code.

## Size gate

`npm run build` runs a minified library build of the whole kit (Lit external)
and of `tokens.css` into `dist/`, as an app's production build ships them, and
[`scripts/size.mjs`](scripts/size.mjs) gzips that output; the build fails
above **33 KB gz** (raised from 28 KB for input kinds and validation,
decision K2, then to 32 KB for card slots, the interactive chip, the warning
toast and undo-safe filtering, decision L2, then to 33 KB for the new look, `pills`
and the `inline` combobox of the launch form). The kit is at about **32.2 KB
gz** of that budget; a change that would cross it plans a budget change
(raise the gate deliberately, with the reason, or shrink something first).
The figure depends a little on the zlib of the Node that measures it (CI's
Node 22 reads about 0.1 KB more than Node 26), so keep that much spare. CSS
inside the components' `css` templates is not minified (an app build does not
minify it either), so a CSS comment there ships: comment a rule in a `//` line
above the template instead. `dist/` is only for the gate: apps consume the
sources.
