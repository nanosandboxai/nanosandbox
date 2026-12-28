# Desktop UI kit + polish — plan of changes (2026-12-09)

> **Status:** implemented on the desktop branch (`claude/desktop-ui-tauri-design-8b02b8`) for 0.4.0.

Source: user feedback after the first native run (screenshots: title bar,
runtime banner, Settings sidebar, Settings rows).

## Phase 1 — Quick fixes (small, user-visible)

| # | Change | Where |
|---|---|---|
| 1.1 | **Logo in the top-left corner**, right after the macOS traffic lights and before the project switcher (20 px, `logo.svg`). Same in the sketch. | `nsb-titlebar.ts`, sketch title-bar template |
| 1.2 | **Settings sidebar icons like the main rail**: drop the coloured tiles; use the rail's monochrome stroke SVG icons (muted, accent when active) with the same 18 px size and active tint. | `nsb-settings` nav, sketch Settings screen |
| 1.3 | **Rename "Sandbox defaults" → "Sandboxes"** (nav item, page title, search terms, docs, tests). | settings sections, docs/desktop.md, usage.md |
| 1.4 | **Settings row layout rule**: label on the LEFT, the control (select, field, toggle, segmented, slider, buttons) aligned to the RIGHT END of the row; help text under the label, not under the control. Applies to every Settings section and every future form. | settings section components (via the new `nsb-row`, Phase 2) |

## Phase 2 — Runtime start-up robustness (the error you hit)

| # | Change |
|---|---|
| 2.1 | Before starting the helper, check the socket path length (macOS 104 / Linux 108 bytes). If too long, show a clear error: "NANOSB_HOME path is too long for a socket (188 > 104). Use a shorter NANOSB_HOME." |
| 2.2 | Capture the helper's stderr. On a failed start, the banner shows the helper's own message (e.g. `path must be shorter than SUN_LEN`) instead of a generic "did not answer within 3000 ms". |
| 2.3 | Workspace restore retries with backoff (1 s → 30 s) instead of logging the same line every few ms; one log line per state change. |
| 2.4 | Banner text: short summary + "Details" disclosure for the full path; "Retry" keeps working. |

## Phase 3 — `@nanosandbox/ui`: our own lightweight component kit (Lit)

Goal: one small design system for the desktop app (and later the web app),
Material-inspired interaction states + motion, built only on **Lit** (no other
runtime deps, no heavy framework).

**3.1 Foundations (tokens)** — `ui/tokens.css`
- Colour roles (surface, on-surface, accent, success/warn/error, outline),
  dark + light, from today's `tokens.css`.
- Type scale (Inter / JetBrains Mono), spacing (4 px grid), radii, elevation.
- **Motion tokens**: durations (`--motion-fast` 120 ms, `--motion-base` 200 ms,
  `--motion-slow` 320 ms) and easings (standard, emphasized, decelerate,
  accelerate). Everything honours `prefers-reduced-motion`.
- State layers (hover / focus / pressed overlays) and a single focus ring.

**3.2 Components** (`nsb-` prefix, each a Lit element, a11y + keyboard built in):
- Actions: `nsb-button` (filled/tonal/outline/ghost/danger, sm/md, icon,
  loading), `nsb-icon-button`.
- Inputs: `nsb-text-field` (text/password/number, prefix/suffix, error),
  `nsb-select` (custom popover list, keyboard nav), `nsb-switch`,
  `nsb-checkbox`, `nsb-segmented`, `nsb-slider`.
- Layout: `nsb-card`, `nsb-row` (label left / control right — encodes rule 1.4),
  `nsb-section`, `nsb-divider`.
- Feedback: `nsb-chip`/`nsb-badge`, `nsb-tooltip`, `nsb-toast`, `nsb-banner`,
  `nsb-progress` (linear/circular), `nsb-skeleton`.
- Overlays: `nsb-dialog` (confirm), `nsb-menu`/popover, `nsb-sheet` (side/bottom).
- Navigation: `nsb-tabs`, `nsb-nav-list` (rail/sidebar items with icons).
- Data: `nsb-table` (light: header, rows, selection, sticky header).
- Motion helpers: ripple/state-layer, enter/leave transitions (fade, scale,
  slide) for dialogs, menus, toasts, sheets, tab changes.

**3.3 Packaging** — a workspace package `ui/` (or `desktop/ui/`, see decision
D1) with its own Vite library build, typed exports, size budget (target
≤ 25 KB gz for the whole kit excluding Lit), Vitest + a11y tests.

**3.4 Gallery** — `ui/gallery.html`: every component, every state, dark/light,
reduced-motion toggle. It is a design reference page, not app mock data.

**3.5 Migration** — replace hand-rolled controls across the app (titlebar,
rail, Workspace, Sandboxes table/drawer, New sandbox sheet, palette, Images,
Volumes, Secrets, Settings) with kit components, screen by screen, keeping
the sketch parity screenshots green.

## Phase 4 — Agent knowledge (so future work follows the rules)

- New project skill **`.claude/skills/nanosandbox-desktop-ui/SKILL.md`**
  (auto-loaded for desktop UI work): design principles, tokens, the component
  catalogue and when to use each, **the label-left / control-right rule**,
  icon rules (monochrome rail style), motion rules, sketch-first + screenshot
  parity workflow, no mock data in the app, test rules (Vitest stub, Playwright
  stub, never real HOME/Keychain).
- AGENTS.md: a short "Desktop UI" section pointing to the skill and the kit.
- `docs/desktop-ui.md`: human-readable version of the same guidelines.

## Order & sizing

1. Phase 1 + Phase 2 together (one task, small) → you can rerun and see it.
2. Phase 3.1–3.4 (kit foundations, components, gallery) — sketch the gallery
   first for your approval.
3. Phase 3.5 migration, screen by screen (Settings first — it uses the most
   controls), each reviewed with parity screenshots.
4. Phase 4 alongside Phase 3 (the skill is written as the kit lands).

## Decisions needed

- **D1 — where the kit lives:** `desktop/ui/` (desktop-only for now) or a
  top-level `ui/` package that the web app (`nanosandbox-ai`) can also install.
- **D2 — motion level:** subtle (Material 3 standard: quick fades/scales) or
  expressive (springy transitions, more movement).

## Decisions (user, 2026-12-09)

- **D1:** shared top-level `ui/` workspace package (`@nanosandbox/ui`), used by
  the desktop app now and installable by the web app later.
- **D2:** subtle motion — Material 3 standard durations/easings, state layers,
  no bounce; full `prefers-reduced-motion` support.
