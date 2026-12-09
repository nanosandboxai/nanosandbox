# @nanosandbox/ui

The Nanosandbox UI kit: design tokens and small `nsb-*` web components built
on [Lit](https://lit.dev) only. The desktop app (`desktop/`) uses it today; the
web app can install it later. The binding visual and behaviour reference is
the approved gallery sketch
[`desktop/design/sketches/ui-kit.html`](../desktop/design/sketches/ui-kit.html).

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
`nsb-*` names of its own (the desktop app has its own `nsb-toast`,
`nsb-split-button`, `settings-row`): the `.` entry registers every tag in the
kit, and defining a tag twice throws.

Lit is a **peer dependency** (`lit` 3.3.3), so an app keeps a single Lit.

## Rules

- **Tokens only.** Components never hard-code a colour, size or duration;
  they read the public tokens from [`src/tokens.css`](src/tokens.css) through
  private `--_*` names with dark fallbacks (`src/internal/styles.ts`), so they
  also render inside an app whose own token file defines only part of the set.
- **Label left, control right.** In forms and settings every control sits in
  an `nsb-row`: label and help on the left, the control at the row's right end
  (≤ 65 % of the row). Help text goes under the label, never under the control.
- **Accessible by default.** Each component carries its role, `aria-*`,
  keyboard handling, a `:focus-visible` ring and a disabled state.
- **Form controls.** Value-holding controls (text field, select, switch,
  checkbox, segmented, slider) extend `src/internal/form-element.ts`: they
  are form-associated (`ElementInternals`), submit under `name`, reset to the
  value they had when first connected (`form.reset()`), are disabled by a
  `<fieldset disabled>`, and expose `checkValidity()` / `reportValidity()` /
  `validationMessage`. `required` makes an empty text field or select, or an
  unchecked checkbox, invalid (`valueMissing`); `description` (set by
  `nsb-row` from its help) is announced as the control's description.
- **Errors.** `error` on `nsb-text-field` and `nsb-select` is the message
  string (shown under the control, announced, `customError` validity);
  `error` on `nsb-checkbox` is a **boolean** (the red state only, no message).
- **Events.** Controls fire `change` / `input` as `CustomEvent`s whose
  `detail` is typed (`{ value }` or `{ checked }`); they bubble and are
  composed.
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

`data-state="hover|focus|pressed"` on a component forces that visual state; it
exists for the gallery, not for app code.

## Size gate

`npm run build` runs a library build of the whole kit (Lit external) into
`dist/` and [`scripts/size.mjs`](scripts/size.mjs) gzips the output plus
`tokens.css`; the build fails above **25 KB gz**. `dist/` is only for the gate:
apps consume the sources.
